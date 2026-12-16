//! Where a launch, stop or delete started from a list of Boxes goes back to (#413). The list's
//! forms send `return`; a request without it goes to the job's page as before.

use laravel::prelude::*;
use serde::{Deserialize, Serialize};

use crate::actions::boxes;
use crate::actions::github::GitHubSource;
use crate::http::handlers::jobs as job_pages;
use crate::models::{BoxRecord, Job, User};

/// A page that lists Boxes and starts their jobs in place. Nothing else is a `return` target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
pub enum ListPage {
    #[serde(rename = "/")]
    Home,
    #[serde(rename = "/boxes")]
    Boxes,
}

impl ListPage {
    pub fn path(self) -> &'static str {
        match self {
            Self::Home => "/",
            Self::Boxes => "/boxes",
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

/// Where a request that started `job`, or found it `busy` in the way, goes: back to the list
/// with the busy sentence as its flash, or else to the job's page.
pub fn after_start(back: Option<ListPage>, job: &Job, busy: Option<String>) -> Redirect {
    match (back, busy) {
        (Some(page), None) => page.back(),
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
