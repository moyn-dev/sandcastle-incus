use laravel::auth::Authenticated;
use laravel::inertia::{self, Page};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::agent_sessions::native;
use crate::actions::archives;
use crate::actions::boxes::Access;
use crate::actions::brain;
use crate::actions::github::GitHubSource;
use crate::actions::redact::Redactor;
use crate::http::handlers::launch::target_props;
use crate::models::{Archive, BoxId, User};

/// A deleted Box's archive: what it was, and the agent sessions in it.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Page> {
    let (archive, access) = archives::readable(GitHubSource::Session(&session), &user, id).await?;

    Ok(inertia::render("Archives/Show", shown(&archive, access).await?))
}

/// What the archive's page shows, for this page and for `sc box archive show`: the archive, its
/// sessions, and the brain's summary of it when there is one.
pub async fn shown(archive: &Archive, access: Access) -> laravel::Result<Value> {
    let known = Redactor::of_archive(archive).await?;
    let sessions: Vec<Value> = native::tree(archives::sessions(archive).await?)
        .into_iter()
        .map(|(agent, session, subagent)| {
            let session = known.session(session);
            json!({
                "agent": agent,
                "id": session.id,
                "path": session.path,
                "bytes": session.bytes,
                "modified": session.modified,
                "subagent": subagent,
            })
        })
        .collect();
    let mut shown = json!({
        "archive": summary(archive, access).await?,
        "sessions": sessions,
    });
    if let Some(brain) = brain::shown(archive).await? {
        shown["brain"] = brain;
    }

    Ok(shown)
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
        "box_id": archive.box_id.map(BoxId),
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
