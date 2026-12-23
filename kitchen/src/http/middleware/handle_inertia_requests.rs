use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::actions::{job_list, job_toast, warnings};
use crate::models::User;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;
        let toast_session = request.session().ok().cloned();
        let toast_user = user.as_ref().map(|user| user.id);
        let counted_session = toast_session.clone();
        let counted_user = user.clone();
        let warned_session = toast_session.clone();
        let warned_user = user.clone();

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
            running_jobs => inertia::lazy(async move || -> laravel::Result<Option<usize>> {
                let (Some(session), Some(user)) = (counted_session, counted_user) else {
                    return Ok(None);
                };
                Ok(Some(job_list::running(GitHubSource::Session(&session), &user).await?))
            }),
            warnings_count => inertia::lazy(async move || -> laravel::Result<Option<usize>> {
                let (Some(session), Some(user)) = (warned_session, warned_user) else {
                    return Ok(None);
                };
                Ok(Some(warnings::count(&mut Viewer::new(GitHubSource::Session(&session), &user)).await?))
            }),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
