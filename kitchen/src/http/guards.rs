use laravel::auth::RequestGuard;
use laravel::container::singleton;
use laravel::model::update;
use laravel::prelude::*;

use crate::actions::cli;
use crate::models::User;

/// `sc`'s requests: the person whose CLI token is in `Authorization: Bearer`.
#[singleton]
pub struct CliTokens;

impl RequestGuard for CliTokens {
    type User = User;

    async fn user(&self, request: &Request) -> laravel::Result<Option<User>> {
        let Some(mut token) = cli::presented(request).await? else {
            return Ok(None);
        };
        update!(token {
            last_used_at: laravel::now(),
        })
        .await?;

        User::find(token.user_id).await
    }
}
