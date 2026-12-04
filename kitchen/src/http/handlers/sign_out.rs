use laravel::auth::Auth;
use laravel::inertia::Inertia;
use laravel::prelude::*;

use crate::http::handlers::home;
use crate::models::User;

/// Signs the person out. Logging out clears the session, and the GitHub token with it.
pub async fn store(auth: Auth<User>, inertia: Inertia) -> laravel::Result<Redirect> {
    auth.logout().await?;
    inertia.clear_history();

    Ok(redirect!(home::show))
}
