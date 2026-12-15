use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;

use crate::actions::jot;
use crate::models::User;

pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Page> {
    let configured = jot::configured(&user).await?;
    Ok(inertia::render("Jot", props! { configured }))
}

#[laravel::input]
#[validate(authenticated)]
pub struct AutomationToken {
    #[validate(required)]
    value: String,
}

pub async fn update(
    Authenticated(user): Authenticated<User>,
    Valid(form): Valid<AutomationToken>,
) -> laravel::Result<Redirect> {
    if let Err(message) = jot::set(&user, &form.value).await? {
        invalid!(value => message);
    }
    Ok(Redirect::to("/jot").with("status", "Jot token saved for future launches."))
}

pub async fn destroy(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    jot::remove(&user).await?;
    Ok(Redirect::to("/jot").with(
        "status",
        "Future launches will omit your jot token. Revoke it in jot to stop existing copies.",
    ))
}
