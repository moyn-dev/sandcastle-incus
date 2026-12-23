use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::actions::warnings;
use crate::models::User;

/// The navigation's count of warnings not dismissed, which the header polls without reloading
/// the page it is on.
pub async fn show(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Json<Value>> {
    let count = warnings::count(&mut Viewer::new(GitHubSource::Session(&session), &user)).await?;

    Ok(Json(json!({ "count": count })))
}
