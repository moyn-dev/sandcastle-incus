use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::actions::archives::{self, TRANSCRIPT_LIMIT};
use crate::http::handlers::archives::{readable, summary};
use crate::models::User;

/// One Claude Code session of a deleted Box, as a transcript: its last `TRANSCRIPT_LIMIT` bytes.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((id, session_id)): Params<(u64, String)>,
) -> laravel::Result<Page> {
    let (archive, access) = readable(&session, &user, id).await?;
    let found = archives::sessions(&archive)
        .await?
        .into_iter()
        .find(|session| session.id == session_id)
        .or_abort(404)?;
    let entries = archives::transcript(&archive, &found).await?;
    let clipped = found.bytes > TRANSCRIPT_LIMIT;

    Ok(inertia::render(
        "Archives/Session",
        props! {
            archive => summary(&archive, access).await?,
            session => found,
            clipped => clipped,
            entries => entries,
        },
    ))
}
