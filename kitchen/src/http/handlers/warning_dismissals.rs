use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::actions::warnings;
use crate::models::User;

#[laravel::input]
#[validate(authenticated)]
pub struct Dismissal {
    /// The keys of the warnings to dismiss: one, or every one the page shows.
    #[validate(required, max_items(500), each(required, max_length(500)))]
    keys: Vec<String>,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Valid(form): Valid<Dismissal>,
) -> laravel::Result<Redirect> {
    warnings::dismiss(&mut Viewer::new(GitHubSource::Session(&session), &user), &form.keys).await?;

    Ok(Redirect::to("/warnings"))
}

/// Shows the dismissed warnings again.
pub async fn destroy(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    warnings::restore(&user).await?;

    Ok(Redirect::to("/warnings"))
}
