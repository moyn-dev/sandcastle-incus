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
