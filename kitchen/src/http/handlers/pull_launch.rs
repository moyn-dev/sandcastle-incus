use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::launch::{self, LaunchForm};
use crate::models::User;

/// The launch page of a pull request. Its Box works on the pull request's head branch.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo, number)): Params<(String, String, u64)>,
) -> laravel::Result<Response> {
    launch::page(&user, &session, launch::numbered(&owner, &repo, "pull", number)?).await
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo, number)): Params<(String, String, u64)>,
    Valid(form): Valid<LaunchForm>,
) -> laravel::Result<Response> {
    let thread = form.thread();
    launch::launch(
        &user,
        &session,
        launch::numbered(&owner, &repo, "pull", number)?,
        form.page,
        thread,
        form.link_to_hub,
        form.update_t3 == Some(true),
    )
    .await
}
