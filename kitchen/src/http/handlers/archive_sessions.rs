use laravel::auth::Authenticated;
use laravel::inertia::{self, Page};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::archives::{self, TRANSCRIPT_LIMIT};
use crate::actions::boxes::Access;
use crate::actions::github::GitHubSource;
use crate::actions::redact::Redactor;
use crate::actions::sessions;
use crate::http::handlers::archives::summary;
use crate::models::{Archive, User};

#[laravel::query]
pub struct Which {
    /// The session's agent: `claude`, `codex` or `agy`. Claude Code without one.
    pub agent: Option<String>,
}

/// One agent session of a deleted Box, as a transcript: its last `TRANSCRIPT_LIMIT` bytes.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((id, session_id)): Params<(u64, String)>,
    Query(which): Query<Which>,
) -> laravel::Result<Page> {
    let (archive, access) = archives::readable(GitHubSource::Session(&session), &user, id).await?;

    Ok(inertia::render(
        "Archives/Session",
        shown(&archive, access, which.agent.as_deref(), &session_id).await?,
    ))
}

/// What the session's page shows, for this page and for `sc box archive session`: the archive,
/// the session, whether its start is cut off, and its entries, redacted. A session the archive
/// does not hold is not found.
pub async fn shown(archive: &Archive, access: Access, agent: Option<&str>, session_id: &str) -> laravel::Result<Value> {
    let agent = sessions::native_named(agent)?.agent;
    let (_, found) = archives::sessions(archive)
        .await?
        .into_iter()
        .find(|(of, session)| *of == agent && session.id == session_id)
        .or_abort(404)?;
    let known = Redactor::of_archive(archive).await?;
    let entries = archives::transcript(archive, agent, &found, &known).await?;
    let clipped = found.bytes > TRANSCRIPT_LIMIT;

    Ok(json!({
        "archive": summary(archive, access).await?,
        "agent": agent,
        "session": known.session(found),
        "clipped": clipped,
        "entries": entries,
    }))
}
