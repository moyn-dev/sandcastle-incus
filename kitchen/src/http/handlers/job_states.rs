use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::github::GitHubSource;
use crate::actions::job_toast;
use crate::actions::{jobs, redact};
use crate::models::User;

/// Where a job stands, for the toast that follows it. The same people see it as see the job.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Json<Value>> {
    let job = jobs::visible(GitHubSource::Session(&session), &user, id).await?;
    job_toast::shown(&session, &job);
    let mut state = job_toast::props(&job);
    // Why it failed, for the card that started it (#567). The sentence is the Kitchen's own,
    // redacted all the same.
    state["failure"] = json!(job.failure.as_deref().map(redact::redact));

    Ok(Json(state))
}
