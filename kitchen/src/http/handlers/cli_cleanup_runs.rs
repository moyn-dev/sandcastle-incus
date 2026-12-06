use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::cleanup::{self, readable};
use crate::http::cli_json;
use crate::http::handlers::cli_cleanup;
use crate::models::User;

/// `sc kitchen cleanup run`: a Kitchen admin starts a run of Cleanup now, in the current mode, as
/// on the page. The run reads issue states with the admin's GitHub grant when there is one.
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    if let Some(refusal) = cli_cleanup::not_an_admin(&user).await? {
        return Ok(refusal);
    }
    let token = cli_json::token(&request).await?;
    let github = readable::token_if_any(cli_json::source(&token), &user).await?;
    let started = cleanup::start(Some(&user), github.as_ref()).await?;

    Ok((StatusCode::ACCEPTED, Json(json!({ "started": started.word() }))).into_response())
}
