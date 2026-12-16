use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::launch::{LaunchTarget, TargetKind};
use crate::http::handlers::launch;
use crate::http::list_page::FromList;
use crate::models::User;

/// The launch page of a repository. Its Box works on the default branch and gets no thread.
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
    Valid(form): Valid<FromList>,
) -> laravel::Result<Response> {
    launch::launch(&user, &session, target(&owner, &repo)?, form.page).await
}

fn target(owner: &str, repo: &str) -> laravel::Result<LaunchTarget> {
    Ok(LaunchTarget {
        repository: launch::repository(owner, repo)?,
        kind: TargetKind::Repository,
    })
}
