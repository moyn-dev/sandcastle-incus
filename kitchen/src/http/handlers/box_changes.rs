use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::box_changes::{self, Preview};
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::http::cli_json;
use crate::models::User;

/// What a relaunch would change on the Box, with the changelogs (#548), for whoever sees the Box.
/// It reads what the Kitchen keeps: it asks neither the Box nor GitHub, so opening it changes nothing.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Json<Preview>> {
    let record = Viewer::new(GitHubSource::Session(&session), &user)
        .find_box(&machine)
        .await?;

    Ok(Json(box_changes::preview(&record).await?))
}

/// `sc box changes` and MCP's `box_changes`: the same preview.
pub async fn cli_show(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Json<Preview>> {
    let token = cli_json::token(&request).await?;
    let record = Viewer::new(cli_json::source(&token), &user).find_box(&machine).await?;

    Ok(Json(box_changes::preview(&record).await?))
}
