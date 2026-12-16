use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde::Serialize;
use serde_json::Value;

use crate::actions::box_list::{self, BoxRow, View};
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::config::herdr::Herdr;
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

/// The Box list: the person's Boxes, other people's Boxes in repositories the person can read,
/// or deleted Boxes. A row says whether the person reaches the Box (`reach`): only then the page
/// offers its terminal and a pairing link. A person's own rows need no GitHub, so their token is asked for only when
/// a row of someone else is in the view.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Query(query): Query<BoxListQuery>,
    herdr: Section<Herdr>,
) -> laravel::Result<Page> {
    let listing = listing(
        GitHubSource::Session(&session),
        &user,
        View::of(query.view.as_deref()),
        herdr.links,
        false,
    )
    .await?;

    Ok(inertia::render(
        "Boxes/Index",
        props! {
            view => listing.view,
            boxes => listing.boxes,
            archives => listing.archives,
            sandcastle_error => listing.sandcastle_error,
            github_error => listing.github_error,
            herdr => herdr.links,
        },
    ))
}

/// The page passes `ask_github: false`: it renders without waiting for GitHub and loads each
/// Box's live status from `/boxes/{machine}/status`. `sc` and the MCP endpoint ask GitHub inline.
pub async fn listing(
    source: GitHubSource<'_>,
    user: &User,
    view: View,
    herdr: bool,
    ask_github: bool,
) -> laravel::Result<Listing> {
    let mut viewer = Viewer::new(source, user);
    let (boxes, sandcastle_error) = box_list::listed(&mut viewer, view, herdr, ask_github).await?;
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
