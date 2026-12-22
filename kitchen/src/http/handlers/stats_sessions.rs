use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::inertia::{self, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::agent_sessions::explorer::{self, Source};
use crate::actions::agent_sessions::detail::{self, Place, Span};
use crate::actions::agent_sessions::{evaluation, insights};
use crate::actions::github::GitHubSource;
use crate::actions::redact::Redactor;
use crate::http::handlers::box_sessions::{is_inertia, needs_token};
use crate::models::{Agent, AgentSession, Archive, BoxId, User};

#[laravel::query]
pub struct Part {
    /// Where the transcript goes on from. Without it, its start.
    pub from: Option<u64>,
    /// Where a part the page already shows starts: the part read ends there.
    pub until: Option<u64>,
    /// A time: the part from `from` on in which it lies, instead of the part at `from`. One that
    /// does not parse is left out.
    pub at: Option<String>,
}

impl Part {
    fn place(&self) -> Place {
        let span = Span {
            from: self.from.unwrap_or(0),
            until: self.until,
        };
        match self.at.as_deref().and_then(|at| at.parse().ok()) {
            Some(at) => Place::At(at, span),
            None => Place::Start(span),
        }
    }
}

/// One session of the sessions explorer (#436): its numbers, every prompt, and its whole
/// transcript a part at a time, for whoever may open its Box's sessions or its archive.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
    Query(part): Query<Part>,
    request: Request,
) -> laravel::Result<Response> {
    let (agent_session, source, _) = match explorer::open(GitHubSource::Session(&session), &user, id).await {
        Err(error) if needs_token(&error) && is_inertia(&request) => {
            return Ok(inertia::location(format!("/stats/sessions/{id}"))?.into_response());
        }
        opened => opened?,
    };
    let archive = Archive::find(agent_session.archive_id).await?.or_abort(404)?;
    let known = explorer::redactor_of(&source).await?;
    let chunk = detail::part(&agent_session, &archive, part.place(), &known).await?;
    let prompts = explorer::prompts(&agent_session, &known).await?;

    head::merge(Head::new().title(format!("Session {}", agent_session.id)));

    Ok(inertia::render(
        "Stats/Session",
        props! {
            session => shown(&agent_session, &source, &archive, &known).await?,
            insight => insights::shown(&agent_session, &known).await?,
            prompts => prompts,
            chunk => chunk,
            parent => related(&agent_session, Related::Parent, &known).await?,
            children => related(&agent_session, Related::Children, &known).await?,
            can_evaluate => evaluation::model().is_some(),
        },
    )
    .into_response())
}

/// The session as its page shows it: the list's row, with what a person wrote about it and how to
/// reach its Box or archive.
async fn shown(session: &AgentSession, source: &Source, archive: &Archive, known: &Redactor) -> laravel::Result<Value> {
    let launcher = User::find(session.user_id).await?.map(|user| user.login);
    let rated_by = match session.rated_by {
        Some(id) => User::find(id).await?.map(|user| user.login),
        None => None,
    };
    let live = matches!(source, Source::Live(_));
    let tokens = session.input_tokens + session.output_tokens;
    let evaluation: Option<Value> = session
        .evaluation
        .as_deref()
        .and_then(|stored| serde_json::from_str(&known.text(stored)).ok());

    Ok(json!({
        "id": session.id,
        "agent": session.agent,
        "session_key": known.text(&session.session_key),
        "title": session.title.as_deref().map(|title| known.text(title)),
        "box_id": session.box_id.map(BoxId),
        "machine": session.machine,
        "repository": format!("{}/{}", session.owner, session.repo),
        "target": session.target().ok().map(|target| target.to_string()),
        "launcher": launcher,
        "models": session.model_names(),
        "started_at": session.started_at,
        "ended_at": session.ended_at,
        "duration_seconds": session.duration_seconds,
        "prompts": session.prompts,
        "tool_calls": session.tool_calls,
        "tool_errors": session.tool_errors,
        "retries": session.retries,
        "input_tokens": session.input_tokens,
        "output_tokens": session.output_tokens,
        "tokens_per_prompt": (session.prompts > 0).then(|| tokens / session.prompts),
        "tool_error_rate": (session.tool_calls > 0).then(|| session.tool_errors as f64 / session.tool_calls as f64),
        "cost_usd": session.cost_usd,
        "errors": session.errors,
        "commits": session.commits,
        "pushed_branch": session.pushed_branch,
        "pull_opened": session.pull_opened,
        "pull_merged": session.pull_merged,
        "first_commit_seconds": session.first_commit_seconds,
        "pull_seconds": session.pull_seconds,
        "rating": session.rating,
        "notes": session.notes.as_deref().map(|notes| known.text(notes)),
        "rated_by": rated_by,
        "rated_at": session.rated_at,
        "evaluation": evaluation,
        "evaluated_at": session.evaluated_at,
        "live": live,
        "live_href": live_href(session, live),
        "archive_href": archive.deleted_at.is_some().then(|| format!("/archives/{}", archive.id)),
        "list_href": session.box_id.map(|id| format!("/stats?box={}", BoxId(id))),
    }))
}

/// The live session's page of a running Box, for an agent whose index key is the session's file
/// name: Claude Code's (the link from before #468, without `?agent=`) and agy's. A Codex session's
/// key is the id inside its file, which the Box's page does not find it by.
fn live_href(session: &AgentSession, live: bool) -> Option<String> {
    let query = match session.agent {
        Agent::Claude => "",
        Agent::Agy => "?agent=agy",
        Agent::Codex | Agent::T3 => return None,
    };
    (live
        && session
            .session_key
            .parse::<crate::actions::sessions::SessionId>()
            .is_ok())
    .then(|| format!("/boxes/{}/sessions/{}{query}", session.machine, session.session_key))
}

enum Related {
    Parent,
    Children,
}

/// The session this one is a subagent of, or its subagents, as links. They are of the same
/// archive, so the same `known` redacts their titles.
async fn related(session: &AgentSession, which: Related, known: &Redactor) -> laravel::Result<Vec<Value>> {
    let same = AgentSession::archive_id.eq(session.archive_id) & AgentSession::agent.eq(session.agent);
    let found = match which {
        Related::Parent => match &session.parent_key {
            Some(parent) => {
                AgentSession::query()
                    .filter(same & AgentSession::session_key.eq(parent.as_str()))
                    .get()
                    .await?
            }
            None => Vec::new(),
        },
        Related::Children => {
            AgentSession::query()
                .filter(same & AgentSession::parent_key.eq(session.session_key.as_str()))
                .order_by(AgentSession::started_at.asc())
                .get()
                .await?
        }
    };

    Ok(found
        .into_iter()
        .map(|related| {
            json!({
                "id": related.id,
                "href": format!("/stats/sessions/{}", related.id),
                "title": related.title.as_deref().map(|title| known.text(title)),
                "prompts": related.prompts,
                "tool_calls": related.tool_calls,
            })
        })
        .collect())
}
