use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::cli::{self, CliLaunch, Found};
use crate::actions::github::GitHubSource;
use crate::actions::launch::{self, BoxName, FirstThread, LaunchTarget, Refusal, RequestKey, Which};
use crate::actions::{owners, sc};
use crate::config::github::GitHub;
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

    let which = which(
        input.as_ref().and_then(|input| input.new) == Some(true),
        input.as_ref().and_then(|input| input.request_id.as_deref()),
    );
    let (status, body) = match which {
        Ok(which) => launch(&user, GitHubSource::Cli(&token), typed, thread, &which, &github).await?,
        Err(refused) => refused,
    };
    Ok((status, Json(body)).into_response())
}

/// The Box a launch asks for: another one with `new`, else the first. A request ID goes with `new`.
pub(super) fn which(new: bool, request_id: Option<&str>) -> Result<Which, (StatusCode, Value)> {
    let unprocessable = |message: &str| error(StatusCode::UNPROCESSABLE_ENTITY, message);
    match (new, request_id) {
        (false, None) => Ok(Which::First),
        (false, Some(_)) => Err(unprocessable("A request ID goes with a request for another Box (new).")),
        (true, None) => Ok(Which::Another(None)),
        (true, Some(key)) => key
            .parse::<RequestKey>()
            .map(|key| Which::Another(Some(key)))
            .map_err(|invalid| unprocessable(&invalid.to_string())),
    }
}

pub(super) async fn launch(
    user: &User,
    source: GitHubSource<'_>,
    typed: &str,
    thread: Option<FirstThread>,
    which: &Which,
    github: &GitHub,
) -> laravel::Result<(StatusCode, Value)> {
    let org = github.org.as_deref().unwrap_or_default();
    let target = match launch::pasted(typed, &laravel::config().social.github_url, org) {
        Ok(target) if owners::admits(target.repository.owner()) => target,
        Ok(target) => {
            let message = format!(
                "{} is not in {org}, the organization this Kitchen launches for.",
                target.repository
            );
            return Ok(error(StatusCode::NOT_FOUND, &message));
        }
        Err(not_a_target) => return Ok(error(StatusCode::UNPROCESSABLE_ENTITY, &not_a_target.to_string())),
    };

    Ok(match cli::launch(user, source, target, thread, which).await? {
        CliLaunch::Ready { name, target, found } => {
            let answer = answer(None, &name, &target, found, false)?;
            (StatusCode::OK, answer)
        }
        CliLaunch::Launching {
            job,
            name,
            target,
            found,
            started,
        } => {
            let answer = answer(Some(job), &name, &target, found, started)?;
            (StatusCode::ACCEPTED, answer)
        }
        CliLaunch::BeingDeleted { name } => error(
            StatusCode::CONFLICT,
            &format!("Box {name} is being deleted. Try again when it is gone."),
        ),
        CliLaunch::BeingStopped { name } => error(
            StatusCode::CONFLICT,
            &format!("Box {name} is being stopped. Try again when it has stopped."),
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
/// (`existing`, `started`), with `note`, a sentence saying so (#547).
fn answer(
    job: Option<u64>,
    name: &BoxName,
    target: &LaunchTarget,
    found: Found,
    started: bool,
) -> laravel::Result<serde_json::Value> {
    let app_url = laravel::config().app.url.trim_end_matches('/').to_owned();
    let mut answer = json!({
        "state": if job.is_some() { "launching" } else { "ready" },
        "machine": name.as_str(),
        "path": sc::path(name)?,
        "url": format!("{app_url}{}", target.path()),
        "existing": found != Found::New,
        "started": started,
        "note": note(job, name, found, started),
    });
    if let Some(job) = job {
        answer["job"] = job.into();
        answer["kind"] = "launch".into();
    }

    Ok(answer)
}

fn note(job: Option<u64>, name: &BoxName, found: Found, started: bool) -> String {
    let made = match found {
        Found::ByRequest => format!("This request made Box {name} already. "),
        Found::New | Found::Existing => String::new(),
    };
    let state = match (job, found, started) {
        (None, Found::ByRequest, _) => "It is ready, so nothing was launched.".to_owned(),
        (None, _, _) => {
            format!("Box {name} is ready already, so nothing was launched. Ask for a new Box to get another one.")
        }
        (Some(job), Found::New, _) => format!("Launching the new Box {name}: job {job}."),
        (Some(job), Found::ByRequest, true) => format!("Launching it again: job {job}."),
        (Some(job), Found::ByRequest, false) => format!("It is launching: job {job}. Nothing new was started."),
        (Some(job), Found::Existing, true) => {
            format!("Launching the existing Box {name} again, which brings it up to date: job {job}.")
        }
        (Some(job), Found::Existing, false) => {
            format!("Box {name} is launching already: job {job}. Nothing new was started.")
        }
    };

    format!("{made}{state}")
}

fn error(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}
