use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::cleanup::page::{self, Shown};
use crate::http::cli_json;
use crate::models::{KitchenPolicy, User};

/// `sc kitchen cleanup show`: what Cleanup's page shows the person. Without a GitHub grant it
/// names only their own Boxes, as the page does without a token in the session.
pub async fn show(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Json<Shown>> {
    let token = cli_json::token(&request).await?;

    Ok(Json(page::shown(cli_json::source(&token), &user).await?))
}

/// The refusal of a person who is not a Kitchen admin, in a sentence `sc` prints. The page asks
/// the same `KitchenPolicy::administer`.
pub async fn not_an_admin(user: &User) -> laravel::Result<Option<Response>> {
    Ok((!user.can(KitchenPolicy::administer, ()).await?).then(|| {
        cli_json::error(
            StatusCode::FORBIDDEN,
            "Only a Kitchen admin may change Cleanup's mode or run it.",
        )
    }))
}
