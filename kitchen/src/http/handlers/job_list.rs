use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::job_list;
use crate::models::User;

/// The jobs the person sees, running first, then the rest, newest first: their own, and those of
/// repositories they can read.
pub async fn index(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Page> {
    let list = job_list::seen(GitHubSource::Session(&session), &user).await?;

    Ok(inertia::render(
        "Jobs/Index",
        props! {
            running => list.running,
            past => list.past,
            github_error => list.github_error,
        },
    ))
}
