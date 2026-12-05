use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::Value;

use crate::actions::job_toast;
use crate::actions::visibility::Viewer;
use crate::models::{Job, User};

/// Where a job stands, for the toast that follows it. The same people see it as see the job.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Json<Value>> {
    let job = Job::find(id).await?.or_abort(404)?;
    if !Viewer::new(&session, &user)
        .sees(job.user_id, &job.repository()?)
        .await?
    {
        return Err(laravel::abort(404));
    }
    job_toast::shown(&session, &job);

    Ok(Json(job_toast::props(&job)))
}
