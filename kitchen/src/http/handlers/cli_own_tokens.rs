use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::cli_tokens::{self, Whose};
use crate::http::cli_json;
use crate::models::User;

#[laravel::query]
pub struct Asked {
    login: Option<String>,
    all: Option<bool>,
}

/// `sc kitchen token list`: the person's own CLI tokens, or, for a Kitchen admin, those of a
/// login (`?login=`) or of everyone (`?all=true`). No token's value is in the answer: the
/// Kitchen has none.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    Query(asked): Query<Asked>,
    request: Request,
) -> laravel::Result<Response> {
    let current = cli_json::token(&request).await?;
    let whose = match asked {
        Asked { login: Some(login), .. } => Whose::Of(login),
        Asked { all: Some(true), .. } => Whose::Everyone,
        _ => Whose::Own,
    };
    let tokens = cli_tokens::listed(&user, &current, whose).await?;

    Ok(Json(json!({ "tokens": tokens })).into_response())
}

/// `sc kitchen token revoke <id>`: ends one of the person's own tokens, with its grant.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<StatusCode> {
    let current = cli_json::token(&request).await?;
    cli_tokens::revoke_own(&user, &current, id).await?;

    Ok(StatusCode::NO_CONTENT)
}
