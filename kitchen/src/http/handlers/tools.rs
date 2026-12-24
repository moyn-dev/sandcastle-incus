use laravel::auth::Authenticated;
use laravel::inertia::{self, Page};
use laravel::prelude::*;

use crate::actions::box_changes::tools::{self, Overview, Scope};
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::http::cli_json;
use crate::models::User;

#[laravel::query]
pub struct ToolsQuery {
    pub boxes: Option<String>,
}

/// The Tools page (#576): each tool's newest release, the Box image's version and the versions on
/// the person's Boxes, with `?boxes=others` the Boxes of others the Dashboard lists too. It reads
/// what the Kitchen keeps and asks no Box; only `others` asks GitHub, as the Dashboard does.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Query(query): Query<ToolsQuery>,
) -> laravel::Result<Page> {
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    let overview = tools::overview(&mut viewer, Scope::of(query.boxes.as_deref())).await?;

    Ok(inertia::render("Tools/Index", serde_json::to_value(&overview)?))
}

/// `sc kitchen tools [--others]` and MCP's `tool_versions`: the page's props.
pub async fn cli_index(
    Authenticated(user): Authenticated<User>,
    Query(query): Query<ToolsQuery>,
    request: Request,
) -> laravel::Result<Json<Overview>> {
    let token = cli_json::token(&request).await?;
    let mut viewer = Viewer::new(cli_json::source(&token), &user);

    Ok(Json(
        tools::overview(&mut viewer, Scope::of(query.boxes.as_deref())).await?,
    ))
}
