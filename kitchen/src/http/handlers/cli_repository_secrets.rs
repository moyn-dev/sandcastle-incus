use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::github::Repository;
use crate::actions::repository_secrets::{self, admin_of};
use crate::http::cli_json;
use crate::models::{CliToken, User};

/// [`admin_of`], with its `403` in the shape `sc` reads, `{"error": …}`. The framework renders an
/// error that carries words as `{"message": …}`.
async fn admin(
    token: &CliToken,
    user: &User,
    owner: &str,
    repo: &str,
) -> laravel::Result<Result<(Repository, laravel::auth::social::Token), Response>> {
    match admin_of(cli_json::source(token), user, owner, repo).await {
        Ok(found) => Ok(Ok(found)),
        Err(refused) if refused.status() == StatusCode::FORBIDDEN => {
            Ok(Err(cli_json::error(StatusCode::FORBIDDEN, &refused.to_string())))
        }
        Err(other) => Err(other),
    }
}

/// `sc kitchen secret list`: what the secrets page shows, never a value.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params((owner, repo)): Params<(String, String)>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let (repository, github) = match admin(&token, &user, &owner, &repo).await? {
        Ok(found) => found,
        Err(refused) => return Ok(refused),
    };
    let listing = repository_secrets::listing(&github, &repository).await?;

    Ok(Json(json!({
        "repository": repository.to_string(),
        "file": listing.file,
        "asked": listing.asked,
        "others": listing.others,
    }))
    .into_response())
}

#[laravel::input]
pub struct SecretValueInput {
    value: Option<String>,
}

/// `sc kitchen secret set`: sets one secret's value. The answer names the secret, not the value.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params((owner, repo, name)): Params<(String, String, String)>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let (repository, _) = match admin(&token, &user, &owner, &repo).await? {
        Ok(found) => found,
        Err(refused) => return Ok(refused),
    };
    let Some(value) = request.parse::<SecretValueInput>().ok().and_then(|input| input.value) else {
        return Ok(cli_json::invalid("value", "Send the value as {\"value\": \"…\"}."));
    };

    Ok(
        match repository_secrets::set_checked(&repository, &name, &value, &user).await? {
            Ok(name) => Json(json!({ "name": name, "set": true })).into_response(),
            Err(refused) => cli_json::invalid(refused.field(), refused.message()),
        },
    )
}

/// `sc kitchen secret unset`: removes one secret's value.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params((owner, repo, name)): Params<(String, String, String)>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let (repository, _) = match admin(&token, &user, &owner, &repo).await? {
        Ok(found) => found,
        Err(refused) => return Ok(refused),
    };
    let had_value = repository_secrets::remove(&repository, &name).await?;

    Ok(Json(json!({ "name": name, "had_value": had_value })).into_response())
}
