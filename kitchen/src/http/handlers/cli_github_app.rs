use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::github_app;
use crate::http::cli_json;
use crate::models::User;

/// `sc kitchen github-app`: the props of the admin page, for a Kitchen admin, and where the
/// browser sets up a new App. The setup itself is GitHub's manifest flow, which needs a browser.
pub async fn show(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let status = github_app::status(cli_json::source(&token), &user).await?;

    let mut answer = serde_json::to_value(status)?;
    answer["setup_url"] = json!(laravel::url::to("/setup/github-app?replace=true"));

    Ok(Json(answer).into_response())
}
