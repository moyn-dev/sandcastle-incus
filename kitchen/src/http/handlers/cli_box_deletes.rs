use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::boxes::launchers_box;
use crate::actions::delete::{self, Started};
use crate::http::cli_json;
use crate::http::handlers::cli_box_stops::started;
use crate::models::User;

/// `sc box delete`: starts the delete job of the person's own Box, as the page's Delete button
/// does. Its sessions are archived first. There is no work check here, as there is none on the
/// page: `sc` shows the last one in its question.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let record = launchers_box(cli_json::source(&token), &user, &machine).await?;

    Ok(match delete::start(&user, &record).await? {
        Started::Deleting(job) => started(&job),
        Started::Busy(job) => cli_json::busy(&job),
    })
}
