use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::config::admission::Admission;
use crate::config::box_token::BoxTokenMode;
use crate::config::github::GitHub;
use crate::http::cli_json;
use crate::models::{KitchenPolicy, User};

/// `sc kitchen status`: who the CLI token is of, whether a GitHub grant is at hand, and the
/// Kitchen's version, organization and, under `network`, its admission. It reads the grant and takes nothing, and asks GitHub
/// nothing.
pub async fn show(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    Ok(Json(status(&user, cli_json::source(&token)).await?).into_response())
}

pub(super) async fn status(
    user: &User,
    source: crate::actions::github::GitHubSource<'_>,
) -> laravel::Result<serde_json::Value> {
    let github = if source.token(user).await.is_ok() {
        "ready"
    } else {
        "needed"
    };

    let mut answer = json!({
        "login": user.login,
        "kitchen_admin": user.can(KitchenPolicy::administer, ()).await?,
        "github": github,
        "version": crate::build::VERSION,
        "org": laravel::config().section::<GitHub>().org.clone(),
    });
    // Only in `launcher` mode: an `app` Kitchen answers as it did before #409.
    let mode = BoxTokenMode::now();
    if !mode.is_app() {
        answer["box_token"] = json!(mode);
    }
    // Only under `network`: an `organization` Kitchen answers as it did before #407.
    let admission = Admission::now();
    if !admission.is_organization() {
        answer["admission"] = json!(admission);
    }

    Ok(answer)
}
