use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::launch::{LaunchTarget, TargetKind};
use crate::http::handlers::launch::{self, LaunchForm};
use crate::models::User;

/// The launch page of a repository. Its Box works on the default branch and gets a thread only
/// when the launcher gives one.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo)): Params<(String, String)>,
) -> laravel::Result<Response> {
    launch::page(&user, &session, target(&owner, &repo)?).await
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo)): Params<(String, String)>,
    Valid(form): Valid<LaunchForm>,
) -> laravel::Result<Response> {
    let thread = form.thread();
    launch::launch(
        &user,
        &session,
        target(&owner, &repo)?,
        form.page,
        thread,
        form.link_to_hub,
        form.update_t3 == Some(true),
    )
    .await
}

fn target(owner: &str, repo: &str) -> laravel::Result<LaunchTarget> {
    Ok(LaunchTarget {
        repository: launch::repository(owner, repo)?,
        kind: TargetKind::Repository,
    })
}
