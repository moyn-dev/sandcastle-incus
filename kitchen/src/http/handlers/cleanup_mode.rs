use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::cleanup;
use crate::http::handlers::cleanup as cleanup_page;
use crate::models::{CleanupMode, KitchenPolicy, User};

/// Only a Kitchen admin may submit it.
#[laravel::input]
#[validate(authorize(KitchenPolicy::administer))]
pub struct SetMode {
    #[validate(required)]
    mode: CleanupMode,
}

/// A Kitchen admin sets Cleanup's mode. It holds from now on, whatever the deploy says.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Valid(form): Valid<SetMode>,
) -> laravel::Result<Response> {
    let mode = form.mode;
    cleanup::set_mode(&user, mode).await?;

    Ok(redirect!(cleanup_page::show)
        .with(
            "status",
            match mode {
                CleanupMode::Off => "Cleanup is off.",
                CleanupMode::Report => "Cleanup only reports from now on.",
                CleanupMode::Act => "Cleanup is on: it stops and deletes from now on.",
            },
        )
        .into_response())
}
