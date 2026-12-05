use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::cleanup::{self, Started};
use crate::actions::github;
use crate::http::handlers::cleanup as cleanup_page;
use crate::models::{KitchenPolicy, User};

/// A Kitchen admin starts a run of Cleanup now, in the current mode. The run reads issue states
/// with the admin's GitHub token when their session has one; without it the run still runs.
pub async fn store(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Response> {
    user.authorize(KitchenPolicy::administer, ()).await?;
    let token = github::token(&session, &user).ok();

    let status = match cleanup::start(Some(&user), token.as_ref()).await? {
        Started::Run(_) => "A run of Cleanup was started.",
        Started::Off => "Cleanup is off, so nothing was run.",
        Started::Busy(_) => "A run of Cleanup is going on already.",
    };

    Ok(redirect!(cleanup_page::show).with("status", status).into_response())
}
