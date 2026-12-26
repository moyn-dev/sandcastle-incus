//! Keep this (#613, ADR-0008 decision 22): a Link Box's launcher keeps its work in an empty
//! private repository they made. Every check runs before a job exists; a refusal is the sheet's
//! error, with what the person typed kept, and nothing is stored.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::actions::box_keep::{self, Refused};
use crate::actions::github::{self, GitHubSource};
use crate::actions::jobs::Start;
use crate::actions::{boxes, launch::LINK_KIND};
use crate::models::User;

#[laravel::input]
#[validate(authenticated)]
pub struct KeepForm {
    #[validate(required)]
    repository: String,
    directory: Option<String>,
}

/// Runs the checks and starts the Keep job, then shows its page.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
    Valid(form): Valid<KeepForm>,
) -> laravel::Result<Redirect> {
    let record = boxes::launchers_box(GitHubSource::Session(&session), &user, &machine).await?;
    if record.kind != LINK_KIND {
        return Err(laravel::abort(404));
    }
    let token = github::token(&session, &user)?;
    let directory = form.directory.as_deref().unwrap_or_default();
    let checked = match box_keep::check(&user, &record, &token, &form.repository, directory).await? {
        Ok(checked) => checked,
        Err(refused @ Refused::Directory) => invalid!(directory => refused.to_string()),
        Err(refused) => invalid!(repository => refused.to_string()),
    };

    match box_keep::start(&user, &record, checked).await? {
        Start::Started(job) => Ok(Redirect::to(format!("/jobs/{}", job.id))),
        Start::Busy(job) => invalid!(repository => format!(
            "{} has an unfinished job already. Keep it when that job has ended.",
            job.machine
        )),
    }
}
