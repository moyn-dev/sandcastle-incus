use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::archives;
use crate::http::cli_json;
use crate::http::handlers::archive_sessions::{Which, shown};
use crate::models::User;

/// `sc box archive session`: one archived session, redacted, as its page shows it.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params((id, session_id)): Params<(u64, String)>,
    Query(which): Query<Which>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let (archive, access) = archives::readable(cli_json::source(&token), &user, id).await?;

    Ok(Json(shown(&archive, access, which.agent.as_deref(), &session_id).await?).into_response())
}
