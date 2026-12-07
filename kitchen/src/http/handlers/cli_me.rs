use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::config::github::GitHub;
use crate::http::cli_json;
use crate::models::{KitchenPolicy, User};

/// `sc kitchen status`: who the CLI token is of, whether a GitHub grant is at hand, and the
/// Kitchen's version and organization. It reads the grant and takes nothing, and asks GitHub
/// nothing.
pub async fn show(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let github = if cli_json::source(&token).token(&user).await.is_ok() {
        "ready"
    } else {
        "needed"
    };

    Ok(Json(json!({
        "login": user.login,
        "kitchen_admin": user.can(KitchenPolicy::administer, ()).await?,
        "github": github,
        "version": crate::build::VERSION,
        "org": laravel::config().section::<GitHub>().org.clone(),
    }))
    .into_response())
}
