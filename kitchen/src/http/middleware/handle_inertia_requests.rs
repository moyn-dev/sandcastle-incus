use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::actions::job_toast;
use crate::models::User;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;
        let toast_session = request.session().ok().cloned();
        let toast_user = user.as_ref().map(|user| user.id);

        Ok(props! {
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
            user => user.map(|user| json!({
                "login": user.login,
                "name": user.name,
                "avatar_url": user.avatar_url,
            })),
            job_toast => inertia::lazy(async move || -> laravel::Result<Option<serde_json::Value>> {
                let (Some(session), Some(user)) = (toast_session, toast_user) else {
                    return Ok(None);
                };
                Ok(job_toast::followed(&session, user).await?.as_ref().map(job_toast::props))
            }),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
