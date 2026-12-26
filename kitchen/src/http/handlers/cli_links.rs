//! A Link preview and Launch for `sc box launch <link>` and MCP (#613, ADR-0008, decision 19). The
//! answer holds checked fields only: the post or page is never in it, and the title and summary,
//! which a model wrote from a stranger's text, come inside the frame of decision 8.

use std::time::Duration;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};
use serde_json::{Value, json};

use crate::actions::cli;
use crate::actions::github::{GitHubSource, GitHubTokenNeeded};
use crate::actions::launch::{self, LinkLaunch};
use crate::actions::links::drafts::{self, Change, MAX_PROMPT};
use crate::actions::links::material;
use crate::actions::sc;
use crate::config::github::GitHub;
use crate::models::{Job, JobKind, LinkDraft, User};

/// How long a preview waits for its summary before it answers without one.
const SUMMARY_WAIT: Duration = Duration::from_secs(15);

#[laravel::input]
pub struct CliLinkInput {
    url: Option<String>,
}

/// `POST /api/cli/links`: the person's preview of the link, made or found.
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let token = cli::presented(&request).await?.or_abort(401)?;
    let url = request.parse::<CliLinkInput>().ok().and_then(|input| input.url);
    let (status, body) = preview(&user, GitHubSource::Cli(&token), url.as_deref().unwrap_or_default()).await?;

    Ok((status, Json(body)).into_response())
}

/// A GitHub link is a Launch Target, not a link to preview: `sc` launches it as before.
pub(super) const IS_A_TARGET: &str =
    "This is a GitHub repository, issue or pull request: launch it as a Launch Target, without a preview.";

pub(super) async fn preview(user: &User, source: GitHubSource<'_>, url: &str) -> laravel::Result<(StatusCode, Value)> {
    if is_a_target(url) {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": IS_A_TARGET, "field": "launch_target" }),
        ));
    }
    // After the Launch Target check, so a GitHub launch through `sc` never counts.
    rate_limit::attempt(&format!("link-previews:{}", user.id), Limit::per_minute(20)).await??;
    let token = match source.token(user).await {
        Ok(token) => token,
        Err(error) if error.is::<GitHubTokenNeeded>() => {
            return Ok((
                StatusCode::PRECONDITION_REQUIRED,
                json!({ "error": "github_token_needed" }),
            ));
        }
        Err(error) => return Err(error),
    };
    let draft = match drafts::preview(user, token, url).await? {
        Ok(draft) => draft,
        Err(refused) => return Ok(error(StatusCode::UNPROCESSABLE_ENTITY, &refused.to_string())),
    };
    let draft = drafts::settled(user, draft.id, SUMMARY_WAIT)
        .await?
        .ok_or_else(|| laravel::Error::msg("the draft went away"))?;

    Ok((StatusCode::OK, checked(&draft)))
}

/// What the person may launch from: the checked fields of their draft.
pub(super) fn checked(draft: &LinkDraft) -> Value {
    let about = match (&draft.title, &draft.summary) {
        (None, None) => Value::Null,
        (title, summary) => {
            let text = format!(
                "Title: {}\n\nSummary: {}\n",
                title.as_deref().unwrap_or_default(),
                summary.as_deref().unwrap_or_default()
            );
            let at = draft.updated_at.to_string();
            json!(material::frame(&draft.url, &at, &text).as_str())
        }
    };

    json!({
        "draft": draft.id,
        "url": draft.url,
        "source": draft.source,
        "summary_state": draft.summary_state,
        "summary_note": draft.summary_note,
        "about": about,
        "repositories": draft.repositories.0,
        "action": draft.action,
        "prompt": draft.prompt,
        "edited": draft.edited,
        "page": format!("{}/links/{}", laravel::config().app.url.trim_end_matches('/'), draft.id),
    })
}

/// Why a launch of a link takes none of the fields a repository's launch takes.
pub(super) const NOT_FOR_A_LINK: &str =
    "new, title, model and link_to do not apply to a link: a person has one Box per link, named by the Kitchen.";

/// Launches the person's draft of `typed`'s link with `prompt`, or with the draft's own prompt.
/// `None` when `typed` is a Launch Target or no link at all, so the caller goes on as before.
/// `more` says the caller gave a field that only a Launch Target takes.
pub(super) async fn launch(
    user: &User,
    typed: &str,
    prompt: Option<&str>,
    more: bool,
) -> laravel::Result<Option<(StatusCode, Value)>> {
    if is_a_target(typed) {
        return Ok(None);
    }
    let draft = match drafts::of_link(user, typed).await? {
        Err(_) => return Ok(None),
        // A Launch takes the draft, so a retry of one whose answer was lost finds its job.
        Ok(_) if more => return Ok(Some(error(StatusCode::UNPROCESSABLE_ENTITY, NOT_FOR_A_LINK))),
        Ok((url, None)) => {
            return Ok(Some(match launch::link_under_way(user, &url).await? {
                Some(job) => launching(&job, &url, false, prompt.is_some())?,
                None => error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "There is no preview of this link. Preview it first: `sc box launch <link>` or the MCP tool preview_link.",
                ),
            }));
        }
        Ok((_, Some(draft))) => draft,
    };
    let draft = match prompt {
        Some(prompt) if prompt.trim().is_empty() => {
            return Ok(Some(error(StatusCode::UNPROCESSABLE_ENTITY, "The prompt is empty.")));
        }
        Some(prompt) if prompt.chars().count() > MAX_PROMPT => {
            return Ok(Some(error(StatusCode::UNPROCESSABLE_ENTITY, "The prompt is too long.")));
        }
        Some(prompt) if prompt != draft.prompt => drafts::change(user, draft.id, Change::Prompt(prompt.to_owned()))
            .await?
            .ok_or_else(|| laravel::Error::msg("the draft went away"))?,
        _ => draft,
    };

    Ok(Some(match launch::start_link(user, &draft).await? {
        Ok(LinkLaunch { job, started: true }) => launching(&job, &draft.url, true, false)?,
        // A request that overlapped the one that started the job: that one took the draft.
        Ok(LinkLaunch { job, started: false })
            if job.kind == JobKind::Launch && drafts::find(user, draft.id).await?.is_none() =>
        {
            launching(&job, &draft.url, false, prompt.is_some())?
        }
        Ok(LinkLaunch { job, started: false }) => (
            StatusCode::CONFLICT,
            json!({
                "error": format!(
                    "Box {} has job {} under way already, so this launch sent no prompt. The prompt waits in the preview: launch again once the job has ended.",
                    job.machine, job.id
                ),
            }),
        ),
        Err(refused) => error(StatusCode::UNPROCESSABLE_ENTITY, &refused.to_string()),
    }))
}

/// A Launch's answer. `with_prompt` says the request gave a prompt that a launch under way
/// already did not take, unless the request was a retry of the one that started it.
fn launching(job: &Job, url: &str, started: bool, with_prompt: bool) -> laravel::Result<(StatusCode, Value)> {
    let name: launch::BoxName = job.machine.parse()?;
    let note = match (started, with_prompt) {
        (true, _) => format!("Launching Box {}: job {}.", job.machine, job.id),
        (false, false) => format!("Box {} launches already: job {}.", job.machine, job.id),
        (false, true) => format!(
            "Box {} launches already: job {}. Unless this request repeats the one that started it, its prompt was not sent.",
            job.machine, job.id
        ),
    };

    Ok((
        StatusCode::ACCEPTED,
        json!({
            "state": "launching",
            "machine": job.machine,
            "path": sc::path(&name)?,
            "url": url,
            "job": job.id,
            "kind": "launch",
            "started": started,
            "note": note,
        }),
    ))
}

/// Whether `typed` is for the Launch Target path: a target, or a link on a GitHub host, which
/// that path refuses in its own words. A link never previews a GitHub page.
fn is_a_target(typed: &str) -> bool {
    let config = laravel::config();
    let org = config.section::<GitHub>().org.as_deref().unwrap_or_default();
    if launch::pasted(typed, &config.social.github_url, org).is_ok() {
        return true;
    }
    let host = |url: &str| {
        url::Url::parse(url.trim()).ok().and_then(|url| {
            url.host_str().map(|host| {
                host.trim_end_matches('.')
                    .trim_start_matches("www.")
                    .to_ascii_lowercase()
            })
        })
    };
    host(typed).is_some_and(|typed| typed == "github.com" || Some(typed) == host(&config.social.github_url))
}

fn error(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}
