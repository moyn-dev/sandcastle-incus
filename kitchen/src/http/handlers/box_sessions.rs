use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::github::{self, GitHubTokenNeeded};
use crate::actions::sc::{self, MachineState};
use crate::actions::sessions::{self, ReadFailed, SessionId};
use crate::http::handlers::launch::target_props;
use crate::models::{BoxPolicy, BoxRecord, User};

#[laravel::query]
pub struct Follow {
    /// Where the transcript goes on from. Without it the page shows the transcript's end.
    pub from: Option<u64>,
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
    let state = state(&record).await;
    let (sessions, error) = if state == "running" {
        match sessions::list(&record.name()?).await {
            Ok(listed) => (listed, None),
            Err(silent) => (Vec::new(), Some(silent.to_string())),
        }
    } else {
        (Vec::new(), None)
    };

    head::merge(Head::new().title(format!("Sessions of {}", record.machine)));

    Ok(inertia::render(
        "Boxes/Sessions",
        props! {
            machine => &record.machine,
            target => target_props(&record.target()?),
            state => state,
            sessions => sessions,
            limit => sessions::SESSIONS,
            error => error,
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

    // Every read, a poll too, asks Sandcastle first: `sc connect` starts a stopped Machine, and a
    // reader must not start a Box that was stopped.
    let state = state(&record).await;
    let (chunk, error) = if state == "running" {
        match sessions::read(&record.name()?, &id, follow.from).await {
            Ok(followed) => (Some(followed), None),
            Err(ReadFailed::NoSuchSession) => return Err(laravel::abort(404)),
            Err(ReadFailed::BoxSilent(silent)) => (None, Some(silent.to_string())),
        }
    } else {
        (None, None)
    };

    head::merge(Head::new().title(format!("{} on {}", id.as_str(), record.machine)));

    Ok(inertia::render(
        "Boxes/Session",
        props! {
            machine => &record.machine,
            target => target_props(&record.target()?),
            state => state,
            session => &id,
            chunk => chunk,
            error => error,
        },
    )
    .into_response())
}

/// The Box of `machine`, if the person can read its repository. Anything else is a `404`.
async fn readable(session: &Session, user: &User, machine: &str) -> laravel::Result<BoxRecord> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .or_abort(404)?;
    let token = github::token(session, user)?;
    // GitHub's answer holds for a minute in the person's own session: a page polls every three
    // seconds, and a call each time would spend a reader's hourly GitHub limit in a few tabs.
    let key = format!("box_view.{}.{}", user.id, record.id);
    let now = laravel::time::Timestamp::from(laravel::now()).as_second();
    if session.get::<i64>(&key).is_some_and(|until| now < until) {
        return Ok(record);
    }
    user.authorize(BoxPolicy::view, (&record, &token)).await?;
    session.put(&key, now + VIEW_SECONDS);

    Ok(record)
}

/// How long a reader's access to a Box, as GitHub answered it, is taken as given.
const VIEW_SECONDS: i64 = 60;

async fn state(record: &BoxRecord) -> &'static str {
    match sc::machines().await {
        Ok(machines) => match machines.iter().find(|listed| listed.name == record.machine) {
            Some(listed) if listed.state == MachineState::Running => "running",
            Some(_) => "stopped",
            None => "absent",
        },
        Err(_) => "unknown",
    }
}

fn needs_token(error: &laravel::Error) -> bool {
    error.downcast_ref::<GitHubTokenNeeded>().is_some()
}

fn is_inertia(request: &Request) -> bool {
    request.header("x-inertia").is_some()
}
