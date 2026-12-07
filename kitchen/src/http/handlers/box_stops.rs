use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::boxes::launchers_box;
use crate::actions::github::GitHubSource;
use crate::actions::stop;
use crate::http::handlers::jobs as job_pages;
use crate::models::User;

/// The launcher stops their Box, in a queued job. What was found of its work is noted on its
/// record and in the job's log.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Response> {
    let record = launchers_box(GitHubSource::Session(&session), &user, &machine).await?;

    match stop::start(&user, &record).await? {
        Ok(job) => Ok(redirect!(job_pages::show, job.id).into_response()),
        Err(job) => Ok(redirect!(job_pages::show, job.id)
            .with(
                "status",
                format!("{} has an unfinished job already. This is it.", job.machine),
            )
            .into_response()),
    }
}
