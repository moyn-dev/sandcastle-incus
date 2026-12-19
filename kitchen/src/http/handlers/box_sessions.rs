use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded};
use crate::actions::sessions::{self, SessionId};
use crate::http::handlers::launch::target_props;
use crate::models::{BoxRecord, User};

#[laravel::query]
pub struct Follow {
    /// Where the transcript goes on from. Without it the page shows the transcript's end.
    pub from: Option<u64>,
    /// The agent whose session it is: `claude`, `codex` or `agy`. Claude Code without one.
    pub agent: Option<String>,
}

/// The Claude Code sessions of a running Box, newest first, for anyone who can read its
/// repository.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let record = match readable(&session, &user, &machine).await {
        Err(error) if needs_token(&error) && is_inertia(&request) => {
            return Ok(inertia::location(format!("/boxes/{machine}/sessions"))?.into_response());
        }
        found => found?,
    };
    let listed = sessions::of_box(&record).await?;

    head::merge(Head::new().title(format!("Sessions of {}", record.machine)));

    Ok(inertia::render(
        "Boxes/Sessions",
        props! {
            machine => &listed.machine,
            target => target_props(&record.target()?),
            state => listed.state,
            sessions => listed.sessions,
            limit => listed.limit,
            error => listed.error,
        },
    )
    .into_response())
}

/// One session as a transcript that grows. The page asks again with `?from=<offset>` for what
/// the agent wrote since; each answer is the entries of whole records, redacted.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((machine, id)): Params<(String, String)>,
    Query(follow): Query<Follow>,
    request: Request,
) -> laravel::Result<Response> {
    let id: SessionId = id.parse().map_err(|_| laravel::abort(404))?;
    let record = match readable(&session, &user, &machine).await {
        // A poll cannot follow GitHub's redirect: the page loads again in full and goes through
        // GitHub there, then comes back to the transcript's end.
        Err(error) if needs_token(&error) && is_inertia(&request) => {
            let path = format!("/boxes/{machine}/sessions/{}", id.as_str());
            return Ok(inertia::location(path)?.into_response());
        }
        found => found?,
    };
    let native = sessions::native_named(follow.agent.as_deref())?;
    let read = sessions::on_box_from(&record, native, id, follow.from).await?;

    head::merge(Head::new().title(format!("{} on {}", read.session.as_str(), record.machine)));

    Ok(inertia::render(
        "Boxes/Session",
        props! {
            machine => &read.machine,
            target => target_props(&record.target()?),
            state => read.state,
            agent => read.agent,
            session => &read.session,
            chunk => read.chunk,
            error => read.error,
        },
    )
    .into_response())
}

/// The Box of `machine`, if the person sees it, as [`sessions::viewable`] decides. The page also
/// sends its launcher through GitHub when their session holds no GitHub token, as it always has.
async fn readable(session: &Session, user: &User, machine: &str) -> laravel::Result<BoxRecord> {
    let record = sessions::viewable(GitHubSource::Session(session), user, machine).await?;
    github::token(session, user)?;

    Ok(record)
}

pub(crate) fn needs_token(error: &laravel::Error) -> bool {
    error.downcast_ref::<GitHubTokenNeeded>().is_some()
}

pub(crate) fn is_inertia(request: &Request) -> bool {
    request.header("x-inertia").is_some()
}
