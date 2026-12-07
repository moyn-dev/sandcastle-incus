use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::archives;
use crate::http::cli_json;
use crate::http::handlers::archives::shown;
use crate::models::User;

/// `sc box archive show`: a deleted Box's archive and its sessions, as the archive's page shows
/// them.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let (archive, access) = archives::readable(cli_json::source(&token), &user, id).await?;

    Ok(Json(shown(&archive, access).await?).into_response())
}
