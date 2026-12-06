use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::job_list::{self, JobList};
use crate::http::cli_json;
use crate::models::User;

/// `sc kitchen job list`: the jobs the person sees, running first, as the job list page shows
/// them.
pub async fn index(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Json<JobList>> {
    let token = cli_json::token(&request).await?;

    Ok(Json(job_list::seen(cli_json::source(&token), &user).await?))
}
