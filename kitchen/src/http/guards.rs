use laravel::auth::RequestGuard;
use laravel::container::singleton;
use laravel::prelude::*;

use crate::actions::cli;
use crate::actions::membership::{self, Standing};
use crate::models::User;

/// `sc`'s requests: the person whose CLI token is in `Authorization: Bearer`, while they are an
/// active member of the organization (`actions::membership`).
#[singleton]
pub struct CliTokens;

impl RequestGuard for CliTokens {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(token) = cli::presented(request).await? else {
            return Ok(None);
        };
        let Some(user) = User::find(token.user_id).await? else {
            return Ok(None);
        };
        match membership::standing(&user).await? {
            Standing::Served => {}
            Standing::Left => return Ok(None),
            Standing::Refused(refusal) => return Err(refusal),
        }
        cli::used(token).await;

        Ok(Some(user))
    }
}

#[singleton]
pub struct JotTokens;

impl RequestGuard for JotTokens {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(token) = request.bearer_token() else {
            return Ok(None);
        };
        if token.len() > 4096 || !token.bytes().all(|c| c.is_ascii_graphic()) {
            return Ok(None);
        }
        let user = crate::actions::jot::caller(token).await?;
        match membership::standing(&user).await? {
            Standing::Served => Ok(Some(user)),
            Standing::Left => Err(laravel::abort_with(
                403,
                "You are no longer a member of the Kitchen’s organization.",
            )),
            Standing::Refused(_) => Err(laravel::abort_with(
                403,
                "The Kitchen could not confirm your organization membership. Sign in with GitHub again.",
            )),
        }
    }
}
