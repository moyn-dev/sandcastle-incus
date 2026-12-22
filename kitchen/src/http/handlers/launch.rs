use laravel::auth::Authenticated;
use laravel::inertia::{self, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::github::{self, GitHubTokenNeeded, Repository};
use crate::actions::launch::{self, Checked, FirstThread, LaunchTarget, Refusal, Started};
use crate::actions::{jobs, t3_hub};
use crate::http::handlers::github_sign_in;
use crate::http::list_page::{self, ListPage};
use crate::models::{Job, User};

/// The body of a launch page's button, or of a list's: where it came from, and the first
/// thread the launcher gave in place of the default one (#438).
#[laravel::input]
#[validate(authenticated)]
pub struct LaunchForm {
    #[serde(rename = "return")]
    pub page: Option<ListPage>,
    message: Option<String>,
    title: Option<String>,
    model: Option<String>,
    /// Whether to link the Box into the launcher's T3 hub (#445). Absent follows the hub.
    pub link_to_hub: Option<bool>,
    /// The Dashboard's Update: restart T3 when the Launch installed another version of it.
    pub update_t3: Option<bool>,
}

impl LaunchForm {
    pub fn thread(&self) -> Option<FirstThread> {
        FirstThread::given(self.message.as_deref(), self.title.as_deref(), self.model.as_deref())
    }
}

/// The launch page of an issue: what a Box for it would be, and the button.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo, number)): Params<(String, String, u64)>,
) -> laravel::Result<Response> {
    page(&user, &session, numbered(&owner, &repo, "issues", number)?).await
}

/// Launches a Box for the issue, or brings the person's Box for it up to date.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo, number)): Params<(String, String, u64)>,
    Valid(form): Valid<LaunchForm>,
) -> laravel::Result<Response> {
    let thread = form.thread();
    launch(
        &user,
        &session,
        numbered(&owner, &repo, "issues", number)?,
        form.page,
        thread,
        form.link_to_hub,
        form.update_t3 == Some(true),
    )
    .await
}

/// A Launch Target's launch page: what a Box for it would be, and the button.
pub async fn page(user: &User, session: &Session, target: LaunchTarget) -> laravel::Result<Response> {
    let token = github::token(session, user)?;

    let page = match launch::check(&token, user, target.clone()).await? {
        Ok(checked) => {
            let job = jobs::unfinished(checked.name.as_str()).await?;
            let exists = crate::models::BoxRecord::query()
                .filter(crate::models::BoxRecord::machine.eq(checked.name.as_str()))
                .exists()
                .await?;
            let hub = t3_hub::hub_of(user)
                .await?
                .filter(|(_, record)| record.machine != checked.name.as_str());
            inertia::render(
                "Launch/Show",
                props! {
                    target => target_props(&checked.target),
                    title => checked.title,
                    branch => checked.branch,
                    refusal => None::<String>,
                    r#box => exists.then(|| json!({
                        "machine": checked.name.as_str(),
                        "job": job.as_ref().map(job_summary),
                    })),
                    hub => hub.map(|(hub, record)| json!({
                        "machine": record.machine,
                        "auto_link": hub.auto_link,
                    })),
                },
            )
            .into_response()
        }
        Err(Refusal::NotFound) => return Err(laravel::abort(404)),
        Err(Refusal::IsPullRequest(pull)) => return Ok(Redirect::to(pull.path()).into_response()),
        Err(refusal) => {
            let status = if matches!(refusal, Refusal::Missing(_)) {
                404
            } else {
                422
            };
            inertia::render(
                "Launch/Show",
                props! {
                    target => target_props(&target),
                    title => None::<String>,
                    branch => String::new(),
                    refusal => refusal.to_string(),
                    r#box => None::<Value>,
                    hub => None::<Value>,
                },
            )
            .with_status(status)
            .into_response()
        }
    };

    Ok(page)
}

/// Launches a Box for a Launch Target, or brings the person's Box for it up to date. From a list
/// (`back`) the person stays on the list, whose row shows the job, and a refusal is the list's
/// flash (#421); from anywhere else they go to the job's page.
pub async fn launch(
    user: &User,
    session: &Session,
    target: LaunchTarget,
    back: Option<ListPage>,
    thread: Option<FirstThread>,
    link_to_hub: Option<bool>,
    update_t3: bool,
) -> laravel::Result<Response> {
    let Some(page) = back else {
        return launch_from(user, session, target, None, thread, link_to_hub, update_t3).await;
    };
    match launch_from(user, session, target.clone(), back, thread, link_to_hub, update_t3).await {
        Err(error) if error.is::<GitHubTokenNeeded>() => Ok(github_sign_in::reauthorize_to_list(session, page)),
        Err(error) if error.status() == StatusCode::NOT_FOUND => {
            Ok(page.back().with("status", not_found(&target)).into_response())
        }
        answered => answered,
    }
}

/// What a list says of a target that does not exist or is not the person's to read. Like the
/// `404` page, it does not say which.
pub fn not_found(target: &LaunchTarget) -> String {
    format!("{target} was not found, or you cannot read it.")
}

async fn launch_from(
    user: &User,
    session: &Session,
    target: LaunchTarget,
    back: Option<ListPage>,
    thread: Option<FirstThread>,
    link_to_hub: Option<bool>,
    update_t3: bool,
) -> laravel::Result<Response> {
    let token = github::token(session, user)?;

    let checked: Checked = match launch::check(&token, user, target.clone()).await? {
        Ok(checked) => checked,
        Err(Refusal::NotFound) => return Err(laravel::abort(404)),
        // The person saw the issue's page, not the pull request's head branch: they see it first.
        Err(Refusal::IsPullRequest(pull)) if back.is_none() => {
            return Ok(Redirect::to(pull.path()).status(303).into_response());
        }
        Err(refusal) => {
            let to = back.map_or_else(|| Redirect::to(target.path()), ListPage::back);
            return Ok(to.with("status", refusal.to_string()).into_response());
        }
    };

    let redirect = match launch::start(user, &token, &checked, thread, link_to_hub, update_t3).await? {
        Started::Launched(job) => {
            // The token is the Box's now. A refresh token works once, so a grant shared with the
            // session, or with a second Box, would break at the first renewal.
            github::forget_token(session);

            list_page::after_start(back, &job, None)
        }
        Started::Busy(job) => list_page::after_start(
            back,
            &job,
            Some(format!("{} has an unfinished {} already.", job.machine, job_kind(&job))),
        ),
    };
    Ok(redirect.into_response())
}

/// The target a path names, `issues` or `pull` and a number. A path that names none is a 404.
pub fn numbered(owner: &str, repo: &str, kind: &str, number: u64) -> laravel::Result<LaunchTarget> {
    LaunchTarget::from_words(repository(owner, repo)?, kind, Some(number)).map_err(|_| laravel::abort(404))
}

pub fn repository(owner: &str, repo: &str) -> laravel::Result<Repository> {
    format!("{owner}/{repo}").parse().map_err(|_| laravel::abort(404))
}

pub fn target_props(target: &LaunchTarget) -> Value {
    let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();

    json!({
        "label": target.to_string(),
        "noun": target.noun(),
        "path": target.path(),
        "github_url": format!("{web}{}", target.path()),
    })
}

pub fn job_summary(job: &Job) -> Value {
    json!({ "id": job.id, "kind": job.kind, "state": job.state })
}

fn job_kind(job: &Job) -> &'static str {
    match job.kind {
        crate::models::JobKind::Launch => "launch",
        crate::models::JobKind::Delete => "delete",
        crate::models::JobKind::Stop => "stop",
        crate::models::JobKind::Bake => "bake",
        crate::models::JobKind::Rebuild => "rebuild",
        crate::models::JobKind::Build => "build",
    }
}
