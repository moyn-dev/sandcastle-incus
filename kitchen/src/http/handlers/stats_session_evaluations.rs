use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::agent_sessions::{evaluation, explorer};
use crate::actions::github::GitHubSource;
use crate::models::User;

/// A person asks for a session's evaluation by the model (#436). Without a model there is none
/// to ask: a `404`.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Redirect> {
    let (agent_session, _, _) = explorer::open(GitHubSource::Session(&session), &user, id).await?;
    if evaluation::model().is_none() {
        return Err(laravel::abort(404));
    }
    evaluation::start(&agent_session).await?;

    Ok(Redirect::to(format!("/stats/sessions/{id}")).status(303))
}
