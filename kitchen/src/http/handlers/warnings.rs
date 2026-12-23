use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::actions::warnings;
use crate::models::User;

/// The warnings of the person's own Boxes (#551), from what the background cached alone, so the
/// page's poll reaches no Box.
pub async fn index(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Page> {
    let shown = warnings::shown(&mut Viewer::new(GitHubSource::Session(&session), &user)).await?;

    Ok(inertia::render(
        "Warnings",
        props! {
            warnings => shown.warnings,
            dismissed => shown.dismissed,
        },
    ))
}
