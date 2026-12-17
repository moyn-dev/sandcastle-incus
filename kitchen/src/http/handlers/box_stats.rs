use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::archives;
use crate::actions::box_stats::Range;
use crate::actions::github::GitHubSource;
use crate::actions::redact;
use crate::actions::stats_view;
use crate::http::handlers::box_sessions::{is_inertia, needs_token};
use crate::http::handlers::launch::target_props;
use crate::models::User;

#[laravel::query]
pub struct StatsQuery {
    pub range: Option<String>,
    /// Read the deleted Box of this archive, also where a live Box has the machine's name now.
    pub archive: Option<u64>,
}

/// A Box's statistics over a range, for whoever sees the Box (the rule of its Sessions page) or,
/// once it is deleted, may read its archive. Only the stored samples are read: no `sc`, no Box.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
    Query(query): Query<StatsQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let range = Range::named(query.range.as_deref());
    let subject = match stats_view::find(GitHubSource::Session(&session), &user, &machine, query.archive).await {
        Err(error) if needs_token(&error) && is_inertia(&request) => {
            let archive = query.archive.map(|id| format!("&archive={id}")).unwrap_or_default();
            return Ok(
                inertia::location(format!("/boxes/{machine}/stats?range={}{archive}", range.as_str()))?.into_response(),
            );
        }
        found => found?,
    };
    let stats = stats_view::stats_of(&subject, range).await?;
    // Captures that could not be read are kept as they are, set aside (#436): the page names them
    // so an operator can look at the file. What the reader said is cut to its shapes.
    let set_aside: Vec<serde_json::Value> = match subject.box_id {
        Some(box_id) => archives::set_aside_of(box_id)
            .await?
            .into_iter()
            .map(|capture| {
                serde_json::json!({
                    "file": capture.file,
                    "why": redact::redact(capture.unreadable.as_deref().unwrap_or_default()),
                    "at": capture.updated_at,
                })
            })
            .collect(),
        None => Vec::new(),
    };

    head::merge(Head::new().title(format!("Statistics of {}", subject.machine)));

    Ok(inertia::render(
        "Boxes/Stats",
        props! {
            machine => &subject.machine,
            box_id => subject.id(),
            title => &subject.title,
            target => target_props(&subject.target),
            state => subject.state,
            archive => subject.archive,
            reach => subject.reach,
            range => range.as_str(),
            ranges => Range::names(),
            step_seconds => range.step_seconds(),
            stats => stats,
            set_aside => set_aside,
        },
    )
    .into_response())
}
