use laravel::auth::Authenticated;
use laravel::inertia::{self, Page};
use laravel::prelude::*;

use crate::actions::cleanup::page;
use crate::actions::github::GitHubSource;
use crate::models::User;

/// Cleanup's page: its mode and rules, its recent runs, and what is in store for each Box.
/// Everyone signed in reads it. A Box of a repository the person cannot read is not named.
pub async fn show(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Page> {
    let shown = page::shown(GitHubSource::Session(&session), &user).await?;

    Ok(inertia::render("Cleanup/Show", shown))
}
