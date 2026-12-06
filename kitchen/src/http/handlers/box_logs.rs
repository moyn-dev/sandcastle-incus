use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::box_list;
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::http::handlers::jobs as job_pages;
use crate::models::User;

/// A Box's launch log: the page of its newest launch, which shows the log by phase.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Response> {
    let record = Viewer::new(GitHubSource::Session(&session), &user)
        .find_box(&machine)
        .await?;
    let launch = box_list::launch_job(&record).await?.or_abort(404)?;

    Ok(redirect!(job_pages::show, launch.id).into_response())
}
