use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::cli::{self, CliLaunch};
use crate::actions::github::GitHubSource;
use crate::actions::launch::{self, BoxName, FirstThread, Found, LaunchTarget, Outcome, Refusal, Which};
use crate::actions::workstations::{self, LinkChoice};
use crate::actions::{owners, sc};
use crate::config::github::GitHub;
use crate::http::cli_json;
use crate::http::handlers::cli_links;
use crate::models::User;

#[laravel::input]
pub struct CliLaunchInput {
    target: Option<String>,
    message: Option<String>,
    title: Option<String>,
    model: Option<String>,
    /// Another Box for the target, beside the ones the person has (#547).
    new: Option<bool>,
    /// The client's key for a request for another Box: a retry with it finds the Box it made.
    request_id: Option<String>,
    /// The Box's Link to: `auto`, `none` or the name of one of the caller's Workstations.
    link_to: Option<String>,
}

/// `sc connect <target>`: the person's Box for what they typed, ready, or launching.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    github: Section<GitHub>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli::presented(&request).await?.or_abort(401)?;
    let input = request.parse::<CliLaunchInput>().ok();
    let typed = input
        .as_ref()
        .and_then(|input| input.target.as_deref())
        .unwrap_or_default();
    let thread = input
        .as_ref()
        .and_then(|input| FirstThread::given(input.message.as_deref(), input.title.as_deref(), input.model.as_deref()));

    let more = input.as_ref().is_some_and(|input| {
        input.new == Some(true)
            || [&input.request_id, &input.title, &input.model, &input.link_to]
                .iter()
                .any(|given| given.as_deref().is_some_and(|given| !given.trim().is_empty()))
    });
    let message = input.as_ref().and_then(|input| input.message.as_deref());
    if let Some((status, body)) = cli_links::launch(&user, typed, message, more).await? {
        return Ok((status, Json(body)).into_response());
    }

    let which = Which::parse(
        None,
        input.as_ref().and_then(|input| input.new) == Some(true),
        input.as_ref().and_then(|input| input.request_id.as_deref()),
    );
    let link = match input.as_ref().and_then(|input| input.link_to.as_deref()) {
        Some(typed) => match workstations::typed(user.id, typed).await? {
            Some(choice) => Some(choice),
            None => return Ok(cli_json::invalid("link_to", workstations::NOT_YOURS)),
        },
        None => None,
    };
    let (status, body) = match which {
        Ok(which) => launch(&user, GitHubSource::Cli(&token), typed, thread, &which, link, &github).await?,
        Err(invalid) => error(StatusCode::UNPROCESSABLE_ENTITY, &invalid.to_string()),
    };
    Ok((status, Json(body)).into_response())
}

pub(super) async fn launch(
    user: &User,
    source: GitHubSource<'_>,
    typed: &str,
    thread: Option<FirstThread>,
    which: &Which,
    link: Option<LinkChoice>,
    github: &GitHub,
) -> laravel::Result<(StatusCode, Value)> {
    let target = match target_of(typed, github) {
        Ok(target) => target,
        Err(refused) => return Ok(refused),
    };

    answered(cli::launch(user, source, target, thread, which, link).await?)
}

/// The Launch Target a person typed, or the answer that refuses it.
pub(super) fn target_of(typed: &str, github: &GitHub) -> Result<LaunchTarget, (StatusCode, Value)> {
    let org = github.org.as_deref().unwrap_or_default();
    match launch::pasted(typed, &laravel::config().social.github_url, org) {
        Ok(target) if owners::admits(target.repository.owner()) => Ok(target),
        Ok(target) => {
            let message = format!(
                "{} is not in {org}, the organization this Kitchen launches for.",
                target.repository
            );
            Err(error(StatusCode::NOT_FOUND, &message))
        }
        Err(not_a_target) => Err(error(StatusCode::UNPROCESSABLE_ENTITY, &not_a_target.to_string())),
    }
}

/// A Launch's outcome as the CLI and MCP answer it.
pub(super) fn answered(launched: CliLaunch) -> laravel::Result<(StatusCode, Value)> {
    Ok(match launched {
        CliLaunch::Box {
            name,
            target,
            job,
            found,
            started,
        } => {
            let status = if job.is_some() {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            (status, answer(&name, &target, job, found, started)?)
        }
        CliLaunch::BeingDeleted { name } => error(
            StatusCode::CONFLICT,
            &format!("Box {name} is being deleted. Try again when it is gone."),
        ),
        CliLaunch::BeingStopped { name } => error(
            StatusCode::CONFLICT,
            &format!("Box {name} is being stopped. Try again when it has stopped."),
        ),
        CliLaunch::BeingKept { name } => error(
            StatusCode::CONFLICT,
            &format!("Box {name} is being kept in a repository. Try again when that has ended."),
        ),
        CliLaunch::BeingBaked { name } => error(
            StatusCode::CONFLICT,
            &format!(
                "{name} is the name the Kitchen bakes a Repository image under, and a bake runs. Try again when it has ended."
            ),
        ),
        CliLaunch::KeepsItsThreads { name } => error(
            StatusCode::CONFLICT,
            &format!(
                "Box {name} is ready or launching already, so a launch would not start your thread. Start it on the Box once it is ready, with the MCP tool start_thread or in its T3."
            ),
        ),
        CliLaunch::NeedsGitHub => (
            StatusCode::PRECONDITION_REQUIRED,
            json!({ "error": "github_token_needed" }),
        ),
        CliLaunch::Refused(Refusal::NotFound) => error(
            StatusCode::NOT_FOUND,
            "There is no such repository, or you cannot read it.",
        ),
        CliLaunch::Refused(refusal) => error(StatusCode::UNPROCESSABLE_ENTITY, &refusal.to_string()),
    })
}

/// The Box, ready (no `job`) or launching, and whether it is new and its job this request's
/// (`existing`, `started`), with `note`, the [`Outcome`] in words (#547).
fn answer(
    name: &BoxName,
    target: &LaunchTarget,
    job: Option<u64>,
    found: Found,
    started: bool,
) -> laravel::Result<serde_json::Value> {
    let app_url = laravel::config().app.url.trim_end_matches('/').to_owned();
    let outcome = Outcome {
        name: name.as_str(),
        job,
        found,
        started,
    };
    let mut answer = json!({
        "state": if job.is_some() { "launching" } else { "ready" },
        "machine": name.as_str(),
        "path": sc::path(name)?,
        "url": format!("{app_url}{}", target.path()),
        "existing": found != Found::New,
        "started": started,
        "note": outcome.to_string(),
    });
    if let Some(job) = job {
        answer["job"] = job.into();
        answer["kind"] = "launch".into();
    }

    Ok(answer)
}

fn error(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}
