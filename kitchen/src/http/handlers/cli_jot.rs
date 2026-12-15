use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::jot;
use crate::http::cli_json;
use crate::models::User;

fn status(user: &User, configured: bool) -> Response {
    Json(json!({ "login": user.login, "configured": configured })).into_response()
}

pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    Ok(status(&user, jot::configured(&user).await?))
}

#[laravel::input]
pub struct AutomationToken {
    value: String,
}

pub async fn update(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let Ok(input) = request.parse::<AutomationToken>() else {
        return Ok(cli_json::invalid(
            "value",
            "Send the jot automation token as {\"value\": \"…\"}.",
        ));
    };
    if let Err(message) = jot::set(&user, &input.value).await? {
        return Ok(cli_json::invalid("value", &message));
    }
    Ok(status(&user, true))
}

pub async fn destroy(Authenticated(user): Authenticated<User>) -> laravel::Result<Response> {
    jot::remove(&user).await?;
    Ok(status(&user, false))
}
