use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::cleanup::{self, readable};
use crate::http::cli_json;
use crate::http::handlers::cli_cleanup;
use crate::models::User;

/// `sc kitchen cleanup run <box>`: a Kitchen admin has Cleanup ask a Box again that it gave up
/// reading, as on the page. The Box must be one `/cleanup` names to them.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    if let Some(refusal) = cli_cleanup::not_an_admin(&user).await? {
        return Ok(refusal);
    }
    let token = cli_json::token(&request).await?;
    let (record, github) = readable::named_box(cli_json::source(&token), &user, &machine).await?;
    cleanup::forget_failed_readings(&record.machine).await?;
    let started = cleanup::start(Some(&user), github.as_ref()).await?;

    Ok((StatusCode::ACCEPTED, Json(json!({ "started": started.word() }))).into_response())
}
