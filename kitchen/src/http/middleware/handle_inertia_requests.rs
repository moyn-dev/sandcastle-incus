use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::models::User;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;

        Ok(props! {
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
            user => user.map(|user| json!({
                "login": user.login,
                "name": user.name,
                "avatar_url": user.avatar_url,
            })),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
