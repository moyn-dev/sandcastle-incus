use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::agent_sessions::explorer::{self, SessionFilters, Visible};
use crate::actions::archives;
use crate::actions::box_stats::Range;
use crate::actions::github::GitHubSource;
use crate::actions::stats_view;
use crate::actions::visibility::Viewer;
use crate::http::handlers::box_sessions::{is_inertia, needs_token};
use crate::models::Agent;
use crate::models::User;

#[laravel::query]
pub struct StatsQuery {
    pub range: Option<String>,
}

/// The Boxes the person sees with their usage and agents' activity over a range: their own,
/// other people's in repositories they can read, and deleted ones they may read. A Kitchen
/// admin's totals also count the shared Boxes they cannot see. Only stored samples are read, so
/// no `sc` runs. Below them, the sessions explorer (#436): every session of the Boxes and
/// archives the person may open, filtered, searched, sorted and paged by the query string.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Query(query): Query<StatsQuery>,
    Query(filters): Query<SessionFilters>,
    request: Request,
) -> laravel::Result<Response> {
    let range = Range::named(query.range.as_deref());
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    let found = async {
        let overview = stats_view::overview(&mut viewer, range).await?;
        let mut visible = Visible::of(&mut viewer).await?;
        let listing = explorer::list(&mut visible, &filters).await?;
        let rebuilds = explorer::rebuilds(&mut visible, &filters).await?;
        laravel::Result::Ok((overview, listing, rebuilds))
    }
    .await;
    let (overview, listing, rebuilds) = match found {
        Err(error) if needs_token(&error) && is_inertia(&request) => {
            let back = request
                .uri()
                .path_and_query()
                .map_or("/stats".to_owned(), ToString::to_string);
            return Ok(inertia::location(back)?.into_response());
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
            sessions => listing,
            rebuilds => rebuilds,
            filters => filters.shown(),
            agent_names => Agent::ALL,
            storage_bytes => archives::stored_bytes().await?,
        },
    )
    .into_response())
}
