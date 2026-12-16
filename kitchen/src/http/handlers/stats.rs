use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::box_stats::Range;
use crate::actions::github::GitHubSource;
use crate::actions::stats_view;
use crate::actions::visibility::Viewer;
use crate::http::handlers::box_sessions::{is_inertia, needs_token};
use crate::models::User;

#[laravel::query]
pub struct StatsQuery {
    pub range: Option<String>,
}

/// The Boxes the person sees with their usage and agents' activity over a range: their own,
/// other people's in repositories they can read, and deleted ones they may read. A Kitchen
/// admin's totals also count the shared Boxes they cannot see. Only stored samples are read, so
/// no `sc` runs.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Query(query): Query<StatsQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let range = Range::named(query.range.as_deref());
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    let overview = match stats_view::overview(&mut viewer, range).await {
        Err(error) if needs_token(&error) && is_inertia(&request) => {
            return Ok(inertia::location(format!("/stats?range={}", range.as_str()))?.into_response());
        }
        found => found?,
    };

    head::merge(Head::new().title("Statistics"));

    Ok(inertia::render(
        "Stats/Index",
        props! {
            range => range.as_str(),
            ranges => Range::names(),
            everyone => overview.everyone,
            boxes => overview.boxes,
            models => overview.models,
            agents => overview.agents,
            others => overview.others,
            github_error => viewer.github_error(),
        },
    )
    .into_response())
}
