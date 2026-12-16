use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::http::handlers::launch;
use crate::http::list_page::FromList;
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
    Valid(form): Valid<FromList>,
) -> laravel::Result<Response> {
    launch::launch(
        &user,
        &session,
        launch::numbered(&owner, &repo, "pull", number)?,
        form.page,
    )
    .await
}
