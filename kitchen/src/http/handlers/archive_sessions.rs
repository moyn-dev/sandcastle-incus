use laravel::auth::Authenticated;
use laravel::inertia::{self, Page};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::archives::{self, TRANSCRIPT_LIMIT};
use crate::actions::boxes::Access;
use crate::actions::github::GitHubSource;
use crate::actions::redact::Redactor;
use crate::http::handlers::archives::summary;
use crate::models::{Archive, User};

/// One Claude Code session of a deleted Box, as a transcript: its last `TRANSCRIPT_LIMIT` bytes.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((id, session_id)): Params<(u64, String)>,
) -> laravel::Result<Page> {
    let (archive, access) = archives::readable(GitHubSource::Session(&session), &user, id).await?;

    Ok(inertia::render(
        "Archives/Session",
        shown(&archive, access, &session_id).await?,
    ))
}

/// What the session's page shows, for this page and for `sc box archive session`: the archive,
/// the session, whether its start is cut off, and its entries, redacted. A session the archive
/// does not hold is not found.
pub async fn shown(archive: &Archive, access: Access, session_id: &str) -> laravel::Result<Value> {
    let found = archives::sessions(archive)
        .await?
        .into_iter()
        .find(|session| session.id == session_id)
        .or_abort(404)?;
    let known = Redactor::of_archive(archive).await?;
    let entries = archives::transcript(archive, &found, &known).await?;
    let clipped = found.bytes > TRANSCRIPT_LIMIT;

    Ok(json!({
        "archive": summary(archive, access).await?,
        "session": known.session(found),
        "clipped": clipped,
        "entries": entries,
    }))
}
