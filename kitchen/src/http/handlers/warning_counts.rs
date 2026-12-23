use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::warnings;
use crate::models::User;

/// The navigation's count of warnings not dismissed, which the header polls without reloading
/// the page it is on: one count of the person's rows.
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Json<Value>> {
    Ok(Json(json!({ "count": warnings::count(&user).await? })))
}
