use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::warnings::{self, Dismiss};
use crate::models::User;

#[laravel::input]
#[validate(authenticated)]
pub struct Dismissal {
    /// The occurrence to dismiss: one of the person's open warnings.
    #[serde(default)]
    warning: Option<u64>,
    /// Every warning the person's count counts now, in place of `warning`.
    #[serde(default)]
    all: bool,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Valid(form): Valid<Dismissal>,
) -> laravel::Result<Redirect> {
    let which = match (form.all, form.warning) {
        (true, _) => Dismiss::All,
        (false, Some(id)) => Dismiss::One(id),
        (false, None) => return Err(laravel::abort_with(422, "Name a warning, or all.")),
    };
    warnings::dismiss(&user, which).await?;

    Ok(Redirect::to("/warnings"))
}

/// Shows the dismissed warnings again.
pub async fn destroy(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    warnings::restore(&user).await?;

    Ok(Redirect::to("/warnings"))
}
