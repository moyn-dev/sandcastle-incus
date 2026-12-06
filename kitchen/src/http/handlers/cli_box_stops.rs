use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::boxes::launchers_box;
use crate::actions::stop;
use crate::http::cli_json;
use crate::models::{Job, User};

/// `sc box stop`: starts the stop job of the person's own Box, as the page's Stop button does.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let record = launchers_box(cli_json::source(&token), &user, &machine).await?;

    Ok(match stop::start(&user, &record).await? {
        Ok(job) => started(&job),
        Err(job) => cli_json::busy(&job),
    })
}

/// `202` with the job `sc` follows.
pub fn started(job: &Job) -> Response {
    let body = json!({ "job": job.id, "kind": job.kind, "machine": job.machine });

    (StatusCode::ACCEPTED, Json(body)).into_response()
}
