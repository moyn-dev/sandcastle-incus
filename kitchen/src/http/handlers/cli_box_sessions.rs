use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::sessions::{self, SessionId};
use crate::http::cli_json;
use crate::http::handlers::box_sessions::Follow;
use crate::models::User;

/// `sc box session list`: a Box's live agent sessions, for the people the sessions page shows
/// them to.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let record = sessions::viewable(cli_json::source(&token), &user, &machine).await?;

    Ok(Json(sessions::of_box(&record).await?).into_response())
}

/// `sc box session show`: one live session, from `?from=<offset>` on, else its end.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params((machine, id)): Params<(String, String)>,
    Query(follow): Query<Follow>,
    request: Request,
) -> laravel::Result<Response> {
    let id: SessionId = id.parse().map_err(|_| laravel::abort(404))?;
    let token = cli_json::token(&request).await?;
    let record = sessions::viewable(cli_json::source(&token), &user, &machine).await?;

    let native = sessions::native_named(follow.agent.as_deref())?;

    Ok(Json(sessions::on_box_from(&record, native, id, follow.from).await?).into_response())
}
