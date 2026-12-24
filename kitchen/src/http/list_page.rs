//! Where a launch, stop or delete started from a page of the Kitchen goes back to (#413, #428).
//! The Dashboard's buttons and the header's launch field send `return`; a request without it goes
//! to the job's page as before.

use laravel::prelude::*;
use serde::{Deserialize, Serialize};

use crate::actions::boxes;
use crate::actions::github::GitHubSource;
use crate::http::handlers::jobs as job_pages;
use crate::models::{BoxRecord, Job, User};

/// A page that starts jobs in place: the Dashboard in each of its views, and the pages the header's
/// launch field stays on. `/boxes` is the list from before #428, which redirects to the Dashboard.
/// Nothing else is a `return` target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
pub enum ListPage {
    #[serde(rename = "/")]
    Home,
    #[serde(rename = "/?view=mine")]
    HomeMine,
    #[serde(rename = "/?view=others")]
    HomeOthers,
    #[serde(rename = "/?view=deleted")]
    HomeDeleted,
    #[serde(rename = "/jobs")]
    Jobs,
    #[serde(rename = "/settings")]
    Settings,
    #[serde(rename = "/boxes")]
    Boxes,
    #[serde(rename = "/tools")]
    Tools,
    #[serde(rename = "/tools?boxes=others")]
    ToolsOthers,
}

impl ListPage {
    pub fn path(self) -> &'static str {
        match self {
            Self::Home => "/",
            Self::HomeMine => "/?view=mine",
            Self::HomeOthers => "/?view=others",
            Self::HomeDeleted => "/?view=deleted",
            Self::Jobs => "/jobs",
            Self::Settings => "/settings",
            Self::Boxes => "/boxes",
            Self::Tools => "/tools",
            Self::ToolsOthers => "/tools?boxes=others",
        }
    }

    /// Back to the list, with `GET` whatever the request's method was.
    pub fn back(self) -> Redirect {
        Redirect::to(self.path()).status(303)
    }
}

/// The body of a launch, stop or delete: where it came from, if from a list.
#[laravel::input]
#[validate(authenticated)]
pub struct FromList {
    #[serde(rename = "return")]
    pub page: Option<ListPage>,
}

/// The flash that names the job a list's button started, so the card follows it (#567).
pub const STARTED_JOB: &str = "started_job";

/// The [`STARTED_JOB`] flash: the job and its Box. Two tabs share the session, so a tab's next
/// page can carry the other tab's flash; a card follows the job only when the Box is its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedJob {
    pub job: u64,
    pub machine: String,
}

/// Where a request that started `job`, or found it `busy` in the way, goes: back to the list
/// with the job and its Box or the busy sentence as its flash, or else to the job's page.
pub fn after_start(back: Option<ListPage>, job: &Job, busy: Option<String>) -> Redirect {
    match (back, busy) {
        (Some(page), None) => page.back().with(
            STARTED_JOB,
            StartedJob {
                job: job.id,
                machine: job.machine.clone(),
            },
        ),
        (Some(page), Some(busy)) => page.back().with("status", busy),
        (None, None) => redirect!(job_pages::show, job.id),
        (None, Some(busy)) => redirect!(job_pages::show, job.id).with("status", format!("{busy} This is it.")),
    }
}

/// [`boxes::launchers_box`] for a stop or delete. From a list, its refusal (`403` to someone who
/// sees the Box, `404` to the rest) is the list's flash instead of an error page.
pub async fn launchers_box(
    session: &Session,
    user: &User,
    machine: &str,
    back: Option<ListPage>,
) -> laravel::Result<Result<BoxRecord, Redirect>> {
    match (
        boxes::launchers_box(GitHubSource::Session(session), user, machine).await,
        back,
    ) {
        (Ok(record), _) => Ok(Ok(record)),
        (Err(error), Some(page)) => match error.status().as_u16() {
            403 => Ok(Err(page.back().with(
                "status",
                format!("Only the launcher of {machine} may stop or delete it."),
            ))),
            404 => Ok(Err(page.back().with("status", format!("There is no Box {machine}.")))),
            _ => Err(error),
        },
        (Err(error), None) => Err(error),
    }
}
