use laravel::prelude::*;

use crate::actions::{cli, github_grant};

/// `sc` signs out: the token it presents ends, with its grant, and the person's GitHub grant
/// that launcher-mode Boxes renew from goes too. The route is outside the `CliTokens` guard, so
/// the token is all it asks for.
pub async fn destroy(request: Request) -> laravel::Result<StatusCode> {
    let token = cli::presented(&request).await?.or_abort(401)?;
    cli::revoke(&token).await?;
    github_grant::forget(token.user_id).await?;

    Ok(StatusCode::NO_CONTENT)
}
