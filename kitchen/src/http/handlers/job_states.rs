use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::Value;

use crate::actions::github::GitHubSource;
use crate::actions::job_toast;
use crate::actions::jobs;
use crate::models::User;

/// Where a job stands, for the toast that follows it. The same people see it as see the job.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Json<Value>> {
    let job = jobs::visible(GitHubSource::Session(&session), &user, id).await?;
    job_toast::shown(&session, &job);

    Ok(Json(job_toast::props(&job)))
}
