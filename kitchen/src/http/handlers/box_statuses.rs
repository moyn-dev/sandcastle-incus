use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::cards::RowStatus;
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::actions::{box_activity, box_changes, box_usage, pull_status};
use crate::models::User;

/// Where a Box's issue and pull request stand on GitHub, and what the Box used and its agents
/// did over the last hour: a card's status (`actions::cards`), for `sc`, MCP and the pages that
/// show one Box. A Box the person does not see is a `404`; GitHub failing is the last status
/// known, marked stale, never an error. Nothing here runs `sc`.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Json<RowStatus>> {
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    let record = viewer.find_box(&machine).await?;
    let status = pull_status::of(&mut viewer, &record).await?;

    Ok(Json(
        RowStatus::of(
            &record,
            Some(status),
            box_usage::of(record.id).await?,
            box_activity::of(record.id).await?,
            // What a relaunch changes is a line on the card: an error loses the line, not the status.
            box_changes::summary(&record)
                .await
                .inspect_err(|error| tracing::warn!(machine, %error, "what a relaunch changes was not read"))
                .ok(),
        )
        .await?,
    ))
}
