use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::archives;
use crate::actions::boxes::{self, Access};
use crate::actions::brain;
use crate::actions::github::GitHubSource;
use crate::actions::transcript;
use crate::http::handlers::launch::target_props;
use crate::models::{Archive, User};

/// A deleted Box's archive: what it was, and the Claude Code sessions in it.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Page> {
    let (archive, access) = readable(&session, &user, id).await?;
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
            archive => summary(&archive, access).await?,
            sessions => sessions,
            if let Some(brain) = brain::shown(&archive).await? {
                brain,
            }
        },
    ))
}

/// A deleted Box's archive, for its launcher and anyone who can read its repository, with what
/// the person may do with it. To anyone else, and while its Box is not deleted, there is none.
/// The launcher's own needs no repository: a stored one that is no name any more is theirs to
/// open and nobody else's.
pub async fn readable(session: &Session, user: &User, id: u64) -> laravel::Result<(Archive, Access)> {
    let archive = archives::find(id).await?.or_abort(404)?;
    if archive.user_id == user.id {
        return Ok((archive, Access::Launcher));
    }
    let repository = archive.repository().map_err(|_| laravel::abort(404))?;
    let access = boxes::access(GitHubSource::Session(session), user, archive.user_id, &repository).await?;
    if !access.can_see() {
        return Err(laravel::abort(404));
    }

    Ok((archive, access))
}

/// An archive as the pages show it to a person with `access` to it. `download` says whether
/// the file itself is theirs to fetch.
pub async fn summary(archive: &Archive, access: Access) -> laravel::Result<Value> {
    let launcher = User::find(archive.user_id).await?.map(|user| user.login);
    let keep_days = archives::keep_days();

    Ok(json!({
        "id": archive.id,
        "file": archive.file,
        "machine": archive.machine,
        "target": match archive.target() {
            Ok(target) => target_props(&target),
            Err(_) => unnamed_target(archive),
        },
        "title": archive.title,
        "login": launcher,
        "bytes": archive.bytes,
        "launched_at": archive.launched_at.to_string(),
        "deleted_at": archive.deleted_at.map(|at| at.to_string()),
        "keep_days": keep_days,
        "download": access.can_reach(),
    }))
}

/// The target of an archive whose stored repository or kind the Kitchen does not read any more,
/// in the shape of `target_props`: the stored words as its label, and GitHub's front page where
/// the target's page would be.
fn unnamed_target(archive: &Archive) -> Value {
    let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();

    json!({
        "label": format!("{}/{}", archive.owner, archive.repo),
        "noun": "repository",
        "path": "/",
        "github_url": web,
    })
}
