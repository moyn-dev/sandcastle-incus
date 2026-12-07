use laravel::auth::Authenticated;
use laravel::inertia::{self, Page};
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::github_app;
use crate::models::User;

/// The GitHub App's status, for Kitchen admins: the App, where it is installed, and what is
/// missing. No secret of the App is among the props.
pub async fn show(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Page> {
    let status = github_app::status(GitHubSource::Session(&session), &user).await?;

    Ok(inertia::render("GitHubApp/Show", status))
}
