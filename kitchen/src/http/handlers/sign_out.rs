use laravel::auth::Auth;
use laravel::inertia::Inertia;
use laravel::prelude::*;

use crate::actions::{github, github_grant};
use crate::http::handlers::home;
use crate::models::User;

/// Signs the person out. Logging out clears the session, and the GitHub token with it. The copy
/// of the token in memory goes too, and so does the grant launcher-mode Boxes renew from.
pub async fn store(auth: Auth<User>, inertia: Inertia) -> laravel::Result<Redirect> {
    if let Some(user) = auth.user().await? {
        github::forget_newest_token(&user);
        github_grant::forget(user.id).await?;
    }
    auth.logout().await?;
    inertia.clear_history();

    Ok(redirect!(home::show))
}
