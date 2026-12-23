use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::box_changes::{self, history::History};
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::http::cli_json;
use crate::models::User;

/// What each Launch of the Box changed on it (#548), newest first, for whoever sees the Box.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Json<History>> {
    let record = Viewer::new(GitHubSource::Session(&session), &user)
        .find_box(&machine)
        .await?;

    Ok(Json(box_changes::history::history(&record).await?))
}

/// `sc box history` and MCP's `box_history`: the same history.
pub async fn cli_index(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Json<History>> {
    let token = cli_json::token(&request).await?;
    let record = Viewer::new(cli_json::source(&token), &user).find_box(&machine).await?;

    Ok(Json(box_changes::history::history(&record).await?))
}
