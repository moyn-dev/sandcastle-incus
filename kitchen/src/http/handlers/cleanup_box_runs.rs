use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::cleanup::{self, Started, readable};
use crate::actions::github::GitHubSource;
use crate::http::handlers::cleanup as cleanup_page;
use crate::models::{KitchenPolicy, User};

/// A Kitchen admin has Cleanup ask a Box again that it gave up reading: the failed readings
/// before do not count any more, and a run starts now when Cleanup is on and none is going on.
/// The Box must be one `/cleanup` names to this admin (`readable::named_box`).
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Response> {
    user.authorize(KitchenPolicy::administer, ()).await?;
    let (record, token) = readable::named_box(GitHubSource::Session(&session), &user, &machine).await?;
    cleanup::forget_failed_readings(&record.machine).await?;

    let status = match cleanup::start(Some(&user), token.as_ref()).await? {
        Started::Run(_) => "A run of Cleanup was started. It asks the Box again.",
        Started::Off => "Cleanup is off, so nothing was run.",
        Started::Busy(_) => "A run of Cleanup is going on already. It or the next one asks the Box again.",
    };

    Ok(redirect!(cleanup_page::show).with("status", status).into_response())
}
