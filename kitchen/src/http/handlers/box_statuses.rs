use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde::Serialize;

use crate::actions::box_activity::{self, BoxActivity};
use crate::actions::box_changes;
use crate::actions::box_usage::{self, BoxUsage};
use crate::actions::dashboard::{self, BoxThreads};
use crate::actions::github::GitHubSource;
use crate::actions::pull_status::{self, BoxStatus};
use crate::actions::visibility::Viewer;
use crate::models::User;

/// A row's status: the pull request status, cached whole on its own, with the Box's CPU and
/// memory and its agents' activity from the stored samples beside it, and its T3 threads as the
/// `t3-attention` tick last read them. The activity's and the threads' texts were redacted before
/// they were stored, and `find_box` admits whoever may read the Box's sessions.
#[derive(Serialize)]
pub struct RowStatus {
    #[serde(flatten)]
    status: BoxStatus,
    usage: Option<BoxUsage>,
    activity: Option<BoxActivity>,
    threads: Option<BoxThreads>,
    /// What a relaunch would bring (#548), from the kept state and GitHub's cached answers.
    changes: Option<box_changes::Summary>,
}

/// Where a Box's issue and pull request stand on GitHub, and what the Box used and its agents
/// did over the last hour, for the Box list, which asks after it rendered and again while it is open. A Box the
/// person does not see is a `404`; GitHub failing is the last status known, marked stale, never
/// an error. Nothing here runs `sc`.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Json<RowStatus>> {
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    let record = viewer.find_box(&machine).await?;

    Ok(Json(RowStatus {
        status: pull_status::of(&mut viewer, &record).await?,
        usage: box_usage::of(record.id).await?,
        activity: box_activity::of(record.id).await?,
        threads: dashboard::threads(&record).await?,
        // What a relaunch changes is a line on the card: an error loses the line, not the status.
        changes: box_changes::summary(&record)
            .await
            .inspect_err(|error| tracing::warn!(machine, %error, "what a relaunch changes was not read"))
            .ok(),
    }))
}
