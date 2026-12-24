use laravel::prelude::*;
use serde::Serialize;
use serde_json::Value;

use crate::actions::box_list::{self, BoxRow, States, View};
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::http::handlers::archives::summary;
use crate::models::User;

#[laravel::query]
pub struct BoxListQuery {
    pub view: Option<String>,
}

/// What the Box list shows of one view, for the page and for `sc box list`.
#[derive(Debug, Serialize)]
pub struct Listing {
    pub view: View,
    pub boxes: Vec<BoxRow>,
    pub archives: Vec<Value>,
    pub sandcastle_error: Option<String>,
    pub github_error: Option<&'static str>,
}

/// The Box list from before #428 is the Dashboard now: `/boxes` keeps its links working by
/// sending them there with the same view, `Mine` when none was named.
pub async fn index(Query(query): Query<BoxListQuery>) -> Redirect {
    Redirect::to(format!("/?view={}", View::of(query.view.as_deref()).word()))
}

/// What `sc box list` and the MCP tool list. They ask GitHub for each row's issue state inline
/// (`ask_github`); the Dashboard loads each Box's live status from `/boxes/{machine}/status`.
pub async fn listing(
    source: GitHubSource<'_>,
    user: &User,
    view: View,
    herdr: bool,
    ask_github: bool,
) -> laravel::Result<Listing> {
    let mut viewer = Viewer::new(source, user);
    let (boxes, sandcastle_error) = box_list::listed(&mut viewer, view, herdr, ask_github, States::Asked).await?;
    let mut archives = Vec::new();
    if view == View::Deleted {
        for (archive, access) in box_list::deleted(&mut viewer).await? {
            archives.push(summary(&archive, access).await?);
        }
    }

    Ok(Listing {
        view,
        boxes,
        archives,
        sandcastle_error,
        github_error: viewer.github_error(),
    })
}
