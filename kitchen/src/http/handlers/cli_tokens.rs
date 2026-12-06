use laravel::prelude::*;

use crate::actions::cli;

/// `sc` signs out: the token it presents ends, with its grant. The route is outside the `CliTokens`
/// guard, so the token is all it asks for.
pub async fn destroy(request: Request) -> laravel::Result<StatusCode> {
    let token = cli::presented(&request).await?.or_abort(401)?;
    cli::revoke(&token).await?;

    Ok(StatusCode::NO_CONTENT)
}
