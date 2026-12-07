use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::boxes::launchers_box;
use crate::actions::delete::{self, Started};
use crate::actions::github::GitHubSource;
use crate::http::handlers::jobs as job_pages;
use crate::models::User;

/// The launcher deletes their Box. Its sessions are archived first, in a queued job; the
/// person is taken to that job's page.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Response> {
    let record = launchers_box(GitHubSource::Session(&session), &user, &machine).await?;

    match delete::start(&user, &record).await? {
        Started::Deleting(job) => Ok(redirect!(job_pages::show, job.id).into_response()),
        Started::Busy(job) => Ok(redirect!(job_pages::show, job.id)
            .with(
                "status",
                format!("{} has an unfinished job already. This is it.", job.machine),
            )
            .into_response()),
    }
}
