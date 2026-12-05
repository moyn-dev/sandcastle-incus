use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::cleanup::{self, Started};
use crate::actions::github;
use crate::http::handlers::cleanup as cleanup_page;
use crate::models::{BoxRecord, KitchenPolicy, User};

/// A Kitchen admin has Cleanup ask a Box again that it gave up reading: the failed readings
/// before do not count any more, and a run starts now when Cleanup is on and none is going on.
///
/// A Kitchen admin is no reader of every repository. The Box must be one `/cleanup` names to this
/// admin: their own, or of a repository GitHub lets them read. Any other, a Box that does not
/// exist, and a GitHub that does not answer are a `404`.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Response> {
    user.authorize(KitchenPolicy::administer, ()).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(&machine))
        .await?
        .or_abort(404)?;
    let token = github::token(&session, &user).ok();
    let sees = record.user_id == user.id
        || match (&token, record.target()) {
            (Some(token), Ok(target)) => github::can_read(token, &target.repository).await.unwrap_or(false),
            _ => false,
        };
    if !sees {
        return Err(laravel::abort(404));
    }
    cleanup::forget_failed_readings(&machine).await?;

    let status = match cleanup::start(Some(&user), token.as_ref()).await? {
        Started::Run(_) => "A run of Cleanup was started. It asks the Box again.",
        Started::Off => "Cleanup is off, so nothing was run.",
        Started::Busy(_) => "A run of Cleanup is going on already. It or the next one asks the Box again.",
    };

    Ok(redirect!(cleanup_page::show).with("status", status).into_response())
}
