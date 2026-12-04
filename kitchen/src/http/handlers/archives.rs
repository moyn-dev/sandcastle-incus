use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::archives;
use crate::actions::boxes;
use crate::actions::brain;
use crate::actions::transcript;
use crate::http::handlers::launch::target_props;
use crate::models::{Archive, User};

/// A deleted Box's archive: what it was, and the Claude Code sessions in it.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Page> {
    let archive = readable(&session, &user, id).await?;
    let sessions: Vec<Value> = transcript::tree(archives::sessions(&archive).await?)
        .into_iter()
        .map(|(session, subagent)| {
            json!({
                "id": session.id,
                "path": session.path,
                "bytes": session.bytes,
                "modified": session.modified,
                "subagent": subagent,
            })
        })
        .collect();

    Ok(inertia::render(
        "Archives/Show",
        props! {
            archive => summary(&archive).await?,
            sessions => sessions,
            if let Some(brain) = brain::shown(&archive).await? {
                brain,
            }
        },
    ))
}

/// A deleted Box's archive, for anyone who can read its repository. To anyone else, and while
/// its Box is not deleted, there is none.
pub async fn readable(session: &Session, user: &User, id: u64) -> laravel::Result<Archive> {
    let archive = archives::find(id).await?.or_abort(404)?;
    if !boxes::access(session, user, archive.user_id, &archive.repository()?)
        .await?
        .can_see()
    {
        return Err(laravel::abort(404));
    }

    Ok(archive)
}

/// An archive as the pages show it.
pub async fn summary(archive: &Archive) -> laravel::Result<Value> {
    let launcher = User::find(archive.user_id).await?.map(|user| user.login);
    let keep_days = archives::keep_days();

    Ok(json!({
        "id": archive.id,
        "file": archive.file,
        "machine": archive.machine,
        "target": target_props(&archive.target()?),
        "title": archive.title,
        "login": launcher,
        "bytes": archive.bytes,
        "launched_at": archive.launched_at.to_string(),
        "deleted_at": archive.deleted_at.map(|at| at.to_string()),
        "keep_days": keep_days,
    }))
}
