use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::actions::warnings::{self, Dismiss};
use crate::models::User;

#[laravel::input]
#[validate(authenticated)]
pub struct Dismissal {
    /// The keys of the warnings to dismiss.
    #[serde(default)]
    #[validate(max_items(500), each(required, max_length(500)))]
    keys: Vec<String>,
    /// Every warning the person has now, in place of `keys`.
    #[serde(default)]
    all: bool,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Valid(form): Valid<Dismissal>,
) -> laravel::Result<Redirect> {
    let which = if form.all {
        Dismiss::All
    } else {
        Dismiss::Keys(&form.keys)
    };
    warnings::dismiss(&mut Viewer::new(GitHubSource::Session(&session), &user), which).await?;

    Ok(Redirect::to("/warnings"))
}

/// Shows the dismissed warnings again.
pub async fn destroy(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    warnings::restore(&user).await?;

    Ok(Redirect::to("/warnings"))
}
