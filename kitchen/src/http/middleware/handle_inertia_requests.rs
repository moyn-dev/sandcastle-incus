use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::actions::github::GitHubSource;
use crate::actions::{job_list, job_toast, warnings, workstations};
use crate::http::list_page;
use crate::models::User;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        let user: Option<User> = request.user().await?;
        let toast_session = request.session().ok().cloned();
        let toast_user = user.as_ref().map(|user| user.id);
        let counted_session = toast_session.clone();
        let counted_user = user.clone();
        let warned_user = user.clone();
        let linking_user = user.as_ref().map(|user| user.id);

        Ok(props! {
            status => request.session().ok().and_then(|session| session.get::<String>("status")),
            started_job => request.session().ok().and_then(|session| session.get::<list_page::StartedJob>(list_page::STARTED_JOB)),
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
                job_list::running(GitHubSource::Session(&session), &user).await
            }),
            // The header's Link to beside the launch field: `W-<n>` and name, never more.
            workstations => inertia::lazy(async move || -> laravel::Result<Option<Vec<serde_json::Value>>> {
                let Some(user_id) = linking_user else {
                    return Ok(None);
                };
                Ok(Some(workstations::named(&workstations::owned(user_id).await?)))
            }),
            warnings_count => inertia::lazy(async move || -> laravel::Result<Option<u64>> {
                let Some(user) = warned_user else {
                    return Ok(None);
                };
                Ok(Some(warnings::count(&user).await?))
            }),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
