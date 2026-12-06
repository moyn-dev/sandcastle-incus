use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::repository_secrets::{self, admin_of};
use crate::http::cli_json;
use crate::models::User;

/// `sc kitchen secret list`: what the secrets page shows, never a value.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    Params((owner, repo)): Params<(String, String)>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let (repository, github) = admin_of(cli_json::source(&token), &user, &owner, &repo).await?;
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
    let (repository, _) = admin_of(cli_json::source(&token), &user, &owner, &repo).await?;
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
    let (repository, _) = admin_of(cli_json::source(&token), &user, &owner, &repo).await?;
    let had_value = repository_secrets::remove(&repository, &name).await?;

    Ok(Json(json!({ "name": name, "had_value": had_value })).into_response())
}
