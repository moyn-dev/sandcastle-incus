use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::json;

use crate::actions::attention::{self, State as Attention};
use crate::actions::github::GitHubSource;
use crate::actions::pairing::{self, Refusal};
use crate::actions::{reach, sc, t3};
use crate::config::attention::Attention as Tick;
use crate::http::cli_json;
use crate::models::{BoxRecord, User};

#[laravel::query]
pub struct Poll {
    pub fresh: Option<u8>,
}

enum View {
    List,
    Sheet,
    Cli,
}

pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
    Query(poll): Query<Poll>,
) -> laravel::Result<Response> {
    let record = reach::find_box(GitHubSource::Session(&session), &user, &machine).await?;
    let view = if poll.fresh == Some(1) { View::Sheet } else { View::List };
    status(record, &user, view).await
}

pub async fn cli_show(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let record = reach::find_box(cli_json::source(&token), &user, &machine).await?;
    status(record, &user, View::Cli).await
}

async fn require_running(machine: &str) -> laravel::Result<()> {
    match sc::running(machine).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(laravel::abort_with(409, "The Box is not running.")),
        Err(_) => Err(laravel::abort_with(503, "Sandcastle did not answer.")),
    }
}

async fn read(machine: &str, fresh: bool) -> laravel::Result<t3::State> {
    require_running(machine).await?;
    t3::read(machine, fresh)
        .await?
        .ok_or_else(|| laravel::abort_with(503, "T3 did not answer."))
}

/// When T3 was last read, how long ago by the Kitchen's clock, and whether that is older than
/// [`attention::STALE_AFTER`], for the list.
struct Observed {
    at: Timestamp,
    age_seconds: i64,
    stale: bool,
}

/// The list's answer from what the `t3-attention` tick last read, which reaches no Box (#552).
/// A Kitchen without the tick reads the Box, as before.
async fn listed(record: &BoxRecord) -> laravel::Result<(t3::State, Option<Observed>)> {
    if !laravel::config().section::<Tick>().tick {
        return Ok((read(&record.machine, false).await?, None));
    }
    let (mut snapshot, stale) = match attention::cached(record).await? {
        Some(Attention::Stopped) => return Err(laravel::abort_with(409, "The Box is not running.")),
        Some(Attention::Running(snapshot)) => {
            let stale = !snapshot.recent();
            (snapshot, stale)
        }
        Some(Attention::Unknown(Some(snapshot))) => (snapshot, true),
        Some(Attention::Unknown(None)) | None => return Err(laravel::abort_with(503, "T3 did not answer.")),
    };
    // A stale read may name a link that was used or revoked since: no countdown from it.
    if stale {
        snapshot.pairings.clear();
    }
    let at = snapshot.observed_at;
    let age_seconds = Timestamp::from(laravel::now()).duration_since(at).as_secs().max(0);
    Ok((snapshot.into_t3(), Some(Observed { at, age_seconds, stale })))
}

async fn status(record: BoxRecord, user: &User, view: View) -> laravel::Result<Response> {
    let (state, observed) = match view {
        View::List => listed(&record).await?,
        View::Sheet | View::Cli => (read(&record.machine, true).await?, None),
    };
    let links = pairing::for_viewer(&record, user, &state).await?;
    let mut body = json!({
        "devices": state.devices,
        "threads": state.threads,
        "unused_link": links.is_some(),
        "expires_at": links.as_ref().map(|(_, entry)| &entry.expires_at),
    });
    if let Some(Observed { at, age_seconds, stale }) = observed {
        body["observed_at"] = json!(at);
        body["age_seconds"] = json!(age_seconds);
        body["stale"] = json!(stale);
    }
    if matches!(view, View::Sheet) {
        body["links"] = json!(links.map(|(link, _)| link.shown()));
    }
    Ok(([("Cache-Control", "private, no-store")], Json(body)).into_response())
}

pub async fn create(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<StatusCode> {
    let record = reach::find_box(GitHubSource::Session(&session), &user, &machine).await?;
    pairing::ask(record, &user).await?.map_err(|why| {
        let code = match why {
            Refusal::Unfinished { .. } | Refusal::NotRunning => 409,
            Refusal::NoLink => 502,
            Refusal::SandcastleSilent => 503,
        };
        laravel::abort_with(code, why.message(&machine))
    })?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn revoke(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<StatusCode> {
    let record = reach::find_box(GitHubSource::Session(&session), &user, &machine).await?;
    let state = read(&machine, true).await?;
    let (_, entry) = pairing::for_viewer(&record, &user, &state).await?.or_abort(404)?;
    let removed = remove(&machine, t3::Kind::Pairing, &entry.id).await?;
    attention::revoked_pairing(&record, &entry.id).await?;
    Ok(removed)
}

pub async fn disconnect(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((machine, id)): Params<(String, String)>,
) -> laravel::Result<StatusCode> {
    reach::find_box(GitHubSource::Session(&session), &user, &machine).await?;
    remove(&machine, t3::Kind::Session, &id).await
}

pub async fn cli_disconnect(
    Authenticated(user): Authenticated<User>,
    Params((machine, id)): Params<(String, String)>,
    request: Request,
) -> laravel::Result<StatusCode> {
    let token = cli_json::token(&request).await?;
    reach::find_box(cli_json::source(&token), &user, &machine).await?;
    remove(&machine, t3::Kind::Session, &id).await
}

async fn remove(machine: &str, kind: t3::Kind, id: &str) -> laravel::Result<StatusCode> {
    require_running(machine).await?;
    if !t3::revoke(machine, kind, id).await? {
        return Err(laravel::abort_with(
            502,
            "T3 could not revoke access. Refresh and try again.",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}
