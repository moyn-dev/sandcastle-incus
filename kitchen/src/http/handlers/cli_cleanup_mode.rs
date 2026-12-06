use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::cleanup;
use crate::http::cli_json;
use crate::http::handlers::cli_cleanup;
use crate::models::{CleanupMode, User};

#[laravel::input]
pub struct CliSetMode {
    mode: Option<CleanupMode>,
}

/// `sc kitchen cleanup set-mode`: a Kitchen admin sets Cleanup's mode, as on the page. It holds
/// from now on, whatever the deploy says.
pub async fn update(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    if let Some(refusal) = cli_cleanup::not_an_admin(&user).await? {
        return Ok(refusal);
    }
    let Some(mode) = request.parse::<CliSetMode>().ok().and_then(|input| input.mode) else {
        return Ok(cli_json::invalid("mode", "The mode is off, report or act."));
    };
    cleanup::set_mode(&user, mode).await?;

    Ok(Json(json!({ "mode": mode })).into_response())
}
