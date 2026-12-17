//! The evaluation of a session, on demand only (#436): the session's redacted prompts and numbers
//! go to the model the brain writes with (`KITCHEN_SUMMARY_MODEL_URL` and `_KEY`), else to the
//! model proxy the Boxes use (`KITCHEN_PROXY_URL` and `_API_KEY`), which answers whether the
//! session reached its goal and where it wasted time. Without either the page offers none.

use laravel::model::update;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::explorer;
use crate::actions::brain::model;
use crate::config::brain::Brain;
use crate::config::launch::Launch;
use crate::jobs::EvaluateSession;
use crate::models::{AgentSession, Archive, BoxRecord, Verdict};

/// How much of the prompts goes to the model, in characters.
const PROMPT_CHARS: usize = 40_000;

/// Where a session's evaluation is asked.
pub struct Model {
    url: String,
    key: String,
    model: String,
}

/// The model to ask, or `None` when the Kitchen has none.
pub fn model() -> Option<Model> {
    let config = laravel::config();
    let brain = config.section::<Brain>();
    let launch = config.section::<Launch>();
    let (url, key) = match (&brain.model_url, &brain.model_key) {
        (Some(url), Some(key)) => (url.clone(), key.clone()),
        _ => (launch.proxy_url.clone()?, launch.proxy_api_key.clone()?),
    };

    Some(Model {
        url,
        key,
        model: brain.model.clone(),
    })
}

/// What the model said of a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    pub goal_reached: Verdict,
    #[serde(default)]
    pub wasted: Vec<String>,
    #[serde(default)]
    pub summary: String,
}

/// Queues the evaluation of a session. Its `evaluation` says `pending` until the job ends.
pub async fn start(session: &AgentSession) -> laravel::Result<()> {
    let mut session = session.clone();
    update!(session {
        evaluation: Some(json!({ "state": "pending" }).to_string()),
    })
    .await?;

    (EvaluateSession { session_id: session.id }).dispatch().await?;

    Ok(())
}

/// The job's work: asks the model and stores its answer, or why there is none.
pub async fn evaluate(session_id: u64) -> laravel::Result<()> {
    let Some(mut session) = AgentSession::find(session_id).await? else {
        return Ok(());
    };
    let stored = match ask(&session).await {
        Ok(evaluation) => {
            let verdict = evaluation.goal_reached;
            update!(session {
                evaluation: Some(json!({ "state": "done", "goal_reached": verdict, "wasted": evaluation.wasted, "summary": evaluation.summary }).to_string()),
                verdict: Some(verdict),
                evaluated_at: Some(Timestamp::from(laravel::now())),
            })
            .await
        }
        Err(error) => {
            tracing::warn!(session = session.id, %error, "a session's evaluation failed");
            update!(session {
                evaluation: Some(json!({ "state": "failed", "error": failure_sentence(&error) }).to_string()),
            })
            .await
        }
    };
    stored?;

    Ok(())
}

/// A failure's sentence for the page. The model's errors name a status, never a body.
fn failure_sentence(error: &laravel::Error) -> String {
    let said = error.to_string();
    if said.starts_with("the model") {
        format!("The evaluation failed: {said}.")
    } else {
        "The evaluation failed. The Kitchen's log says why.".to_owned()
    }
}

async fn ask(session: &AgentSession) -> laravel::Result<Evaluation> {
    let Some(model) = model() else {
        return Err(laravel::Error::msg("the model is not configured any more"));
    };
    let archive = Archive::find(session.archive_id)
        .await?
        .ok_or_else(|| laravel::Error::msg("the session's archive is gone"))?;
    let source = match (archive.deleted_at, archive.box_id) {
        (None, Some(box_id)) => match BoxRecord::find(box_id).await? {
            Some(record) => explorer::Source::Live(record),
            None => explorer::Source::Archived(archive.clone()),
        },
        _ => explorer::Source::Archived(archive.clone()),
    };
    let known = explorer::redactor_of(&source).await?;
    let prompts = explorer::prompts(session, &known).await?;
    let question = known.text(&question(session, &archive, &prompts));
    let answer = model::ask_at(&model.url, &model.key, &model.model, &question).await?;
    let answer = known.text(&answer);
    let mut evaluation = parse(&answer).ok_or_else(|| laravel::Error::msg("the model's answer is no evaluation"))?;
    evaluation.wasted.truncate(10);

    Ok(evaluation)
}

/// What the model is asked: the goal, the numbers and the prompts, at most [`PROMPT_CHARS`] of
/// them, the earliest first.
pub fn question(session: &AgentSession, archive: &Archive, prompts: &[explorer::Prompt]) -> String {
    let goal = match archive.target() {
        Ok(target) => format!("{target}: {}", archive.title.as_deref().unwrap_or("no title")),
        Err(_) => format!("{}/{}", archive.owner, archive.repo),
    };
    let numbers = json!({
        "duration_seconds": session.duration_seconds,
        "prompts": session.prompts,
        "tool_calls": session.tool_calls,
        "tool_errors": session.tool_errors,
        "retries": session.retries,
        "input_tokens": session.input_tokens,
        "output_tokens": session.output_tokens,
        "commits": session.commits,
        "pushed_branch": session.pushed_branch,
        "pull_opened": session.pull_opened,
        "pull_merged": session.pull_merged,
        "first_commit_seconds": session.first_commit_seconds,
        "pull_seconds": session.pull_seconds,
    });
    let mut said = String::new();
    for (number, prompt) in prompts.iter().enumerate() {
        let next = format!("--- prompt {} ---\n{}\n", number + 1, prompt.text);
        if said.chars().count() + next.chars().count() > PROMPT_CHARS {
            said.push_str("--- the later prompts are left out ---\n");
            break;
        }
        said.push_str(&next);
    }

    format!(
        "You review a coding agent's session in a development Box.\n\
         The Box was launched for: {goal}\n\
         The session's numbers: {numbers}\n\
         The person's prompts, in order:\n{said}\n\
         Answer with one JSON object and nothing else: \
         {{\"goal_reached\": \"yes\" | \"partly\" | \"no\", \
         \"wasted\": [up to 5 short sentences, each naming where the session lost time], \
         \"summary\": \"two or three sentences\"}}"
    )
}

/// The evaluation in the model's answer: the first JSON object in it.
pub fn parse(answer: &str) -> Option<Evaluation> {
    let start = answer.find('{')?;
    let end = answer.rfind('}')?;

    serde_json::from_str(answer.get(start..=end)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_with_text_around_its_object_is_read() {
        let answer = "Here it is:\n```json\n{\"goal_reached\": \"partly\", \"wasted\": [\"Ran the tests three times.\"], \"summary\": \"Close.\"}\n```";

        assert_eq!(
            parse(answer),
            Some(Evaluation {
                goal_reached: Verdict::Partly,
                wasted: vec!["Ran the tests three times.".into()],
                summary: "Close.".into(),
            })
        );
        assert_eq!(parse("{\"goal_reached\": \"maybe\"}"), None);
        assert_eq!(parse("no json"), None);
    }
}
