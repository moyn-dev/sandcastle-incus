use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::pull_status::{self, BoxStatus};
use crate::actions::visibility::Viewer;
use crate::models::User;

/// Where a Box's issue and pull request stand on GitHub, for the Box list, which asks after it
/// rendered and again while it is open. A Box the person does not see is a `404`; GitHub failing
/// is the last status known, marked stale, never an error.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Json<BoxStatus>> {
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    let record = viewer.find_box(&machine).await?;

    Ok(Json(pull_status::of(&mut viewer, &record).await?))
}
