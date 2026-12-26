use laravel::auth::Authenticated;
use laravel::inertia::{self, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::github::{self, GitHubTokenNeeded, Repository};
use crate::actions::jobs;
use crate::actions::launch::{self, Checked, FirstThread, Found, LaunchTarget, Refusal, Target, Which};
use crate::actions::workstations::{self, LinkChoice};
use crate::http::handlers::github_sign_in;
use crate::http::list_page::{self, ListPage};
use crate::models::{BoxRecord, Job, JobKind, User, Workstation, WorkstationRule};
use laravel::validation::invalid;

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
    /// The Dashboard's Update: restart T3 when the Launch installed another version of it.
    pub update_t3: Option<bool>,
    /// A list row's Launch again: the person's Box of that name, not the target's first one.
    machine: Option<String>,
    /// "Launch another": another Box for the target (#547), with the key the page rendered.
    another: Option<bool>,
    request_id: Option<String>,
    /// The Box's Link to (ADR-0009): `auto`, `none` or one of the person's Workstations. Absent
    /// keeps a relaunched Box's choice.
    link_to: Option<String>,
}

/// The Link to a form gave, looked up among the person's own Workstations. A word that names
/// none of them is a field error on `link_to`.
pub async fn link_to(user: &User, typed: Option<&str>) -> laravel::Result<Option<LinkChoice>> {
    let Some(typed) = typed else {
        return Ok(None);
    };
    match workstations::typed(user.id, typed).await? {
        Some(choice) => Ok(Some(choice)),
        None => invalid!(link_to => workstations::NOT_YOURS),
    }
}

/// What a person asked a Launch from a page for, besides its target.
pub struct Asked {
    pub back: Option<ListPage>,
    pub thread: Option<FirstThread>,
    /// The Box's Link to (ADR-0009). `None` keeps a relaunched Box's choice.
    pub link: Option<LinkChoice>,
    pub update_t3: bool,
    pub which: Which,
}

impl LaunchForm {
    /// What the form asks for. A Box name or request ID that cannot be one is a `422`, and so is
    /// a request ID without "Launch another", as on `/api/cli/launches`.
    pub async fn asked(self, user: &User) -> laravel::Result<Asked> {
        let link = link_to(user, self.link_to.as_deref()).await?;
        let which = Which::parse(
            self.machine.as_deref(),
            self.another == Some(true),
            self.request_id.as_deref(),
        )
        .map_err(|invalid| laravel::abort_with(422, invalid.to_string()))?;

        Ok(Asked {
            thread: FirstThread::given(self.message.as_deref(), self.title.as_deref(), self.model.as_deref()),
            back: self.page,
            link,
            update_t3: self.update_t3 == Some(true),
            which,
        })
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
    launch(
        &user,
        &session,
        numbered(&owner, &repo, "issues", number)?,
        form.asked(&user).await?,
    )
    .await
}

/// A Launch Target's launch page: what a Box for it would be, and the button.
pub async fn page(user: &User, session: &Session, target: LaunchTarget) -> laravel::Result<Response> {
    let token = github::token(session, user)?;

    let page = match launch::check(&token, user, target.clone(), &Which::First).await? {
        Ok(checked) => {
            let job = jobs::unfinished(checked.name.as_str()).await?;
            let exists = BoxRecord::query()
                .filter(BoxRecord::machine.eq(checked.name.as_str()))
                .exists()
                .await?;
            let mut boxes = Vec::new();
            let records = boxes_for(user, &checked.target).await?;
            let first = records.iter().find(|record| record.machine == checked.name.as_str());
            let link_to = link_props(user, &checked.target, first).await?;
            for record in &records {
                let job = jobs::unfinished(&record.machine).await?;
                boxes.push(json!({
                    "machine": record.machine,
                    "branch": record.branch,
                    "job": job.as_ref().map(job_summary),
                }));
            }
            inertia::render(
                "Launch/Show",
                props! {
                    target => target_props(&checked.target.clone().into()),
                    title => checked.title,
                    branch => checked.branch,
                    refusal => None::<String>,
                    r#box => exists.then(|| json!({
                        "machine": checked.name.as_str(),
                        "job": job.as_ref().map(job_summary),
                    })),
                    boxes => boxes,
                    request_id => laravel::str::random(32),
                    link_to => link_to,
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
                    target => target_props(&target.clone().into()),
                    title => None::<String>,
                    branch => String::new(),
                    refusal => refusal.to_string(),
                    r#box => None::<Value>,
                    boxes => Vec::<Value>::new(),
                    request_id => None::<String>,
                    link_to => None::<Value>,
                },
            )
            .with_status(status)
            .into_response()
        }
    };

    Ok(page)
}

/// The launch page's Link to: the Box's own choice (`auto` for a Box not made yet), the person's
/// Workstations, and the one Automatic gives this target by the person's rules, `None` for
/// Don't link.
async fn link_props(user: &User, target: &LaunchTarget, record: Option<&BoxRecord>) -> laravel::Result<Value> {
    let own = workstations::owned(user.id).await?;
    let rules: Vec<_> = WorkstationRule::query()
        .filter(WorkstationRule::user_id.eq(user.id))
        .get()
        .await?
        .iter()
        .map(WorkstationRule::rule)
        .collect();
    let registered: Vec<_> = own.iter().map(Workstation::registered).collect();
    let automatic = workstations::automatic(
        user.id,
        target.repository.owner(),
        target.repository.name(),
        record.and_then(|record| record.github_repository_id),
        &rules,
        &registered,
    )
    .and_then(|id| own.iter().find(|workstation| workstation.workstation_id() == id));

    Ok(json!({
        "choice": record.map_or(LinkChoice::Automatic, BoxRecord::link_to).word(),
        "automatic": automatic.map(|workstation| workstation.name.clone()),
        "workstations": workstations::named(&own),
    }))
}

/// Every Box the person has for the target, the first one first and then by number.
async fn boxes_for(user: &User, target: &LaunchTarget) -> laravel::Result<Vec<BoxRecord>> {
    let mut mine = BoxRecord::user_id.eq(user.id) & BoxRecord::kind.eq(target.kind_word());
    if let Some(number) = target.number() {
        mine &= BoxRecord::number.eq(number);
    }
    let mut records = Vec::new();
    for record in BoxRecord::query().filter(mine).get().await? {
        if record.is_for(&target.clone().into())? {
            records.push(record);
        }
    }
    records.sort_by_key(|record| record.instance.unwrap_or(1));

    Ok(records)
}

/// Launches the Box a page asked for, for a Launch Target: the person's first Box for it, one of
/// theirs by name, or another. From a list (`back`) the person stays on the list, whose row shows
/// the job, and a refusal is the list's flash (#421); from anywhere else they go to the job's page.
pub async fn launch(user: &User, session: &Session, target: LaunchTarget, asked: Asked) -> laravel::Result<Response> {
    let Some(page) = asked.back else {
        return launch_from(user, session, target, asked).await;
    };
    match launch_from(user, session, target.clone(), asked).await {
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

async fn launch_from(user: &User, session: &Session, target: LaunchTarget, asked: Asked) -> laravel::Result<Response> {
    let Asked {
        back,
        thread,
        link,
        update_t3,
        which,
    } = asked;
    let token = github::token(session, user)?;

    let checked: Checked = match launch::check(&token, user, target.clone(), &which).await? {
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

    let started = match launch::start(user, &token, &checked, thread, link, update_t3).await? {
        Ok(started) => started,
        Err(refusal) => {
            let to = back.map_or_else(|| Redirect::to(target.path()), ListPage::back);
            return Ok(to.with("status", refusal.to_string()).into_response());
        }
    };
    if started.started {
        // The token is the Box's now. A refresh token works once, so a grant shared with the
        // session, or with a second Box, would break at the first renewal.
        github::forget_token(session);
    }
    let job = &started.job;
    // The page says what the request came to when it found the Box an earlier submit made.
    let status = if started.found == Found::ByRequest && job.kind == JobKind::Launch {
        Some(started.outcome().to_string())
    } else if !started.started {
        Some(format!("{} has an unfinished {} already.", job.machine, job_kind(job)))
    } else {
        None
    };
    let redirect = list_page::after_start(back, job, status);
    Ok(redirect.into_response())
}

/// The target a path names, `issues` or `pull` and a number. A path that names none is a 404.
pub fn numbered(owner: &str, repo: &str, kind: &str, number: u64) -> laravel::Result<LaunchTarget> {
    LaunchTarget::from_words(repository(owner, repo)?, kind, Some(number)).map_err(|_| laravel::abort(404))
}

pub fn repository(owner: &str, repo: &str) -> laravel::Result<Repository> {
    format!("{owner}/{repo}").parse().map_err(|_| laravel::abort(404))
}

/// A target as the pages and `sc` name it. A link has no launch page of its own, so its `path`
/// is the drafts, its `github_url` is the link itself, and `link` says so.
pub fn target_props(target: &Target) -> Value {
    let target = match target {
        Target::Repository(target) => target,
        Target::Link(link) => {
            return json!({
                "label": link.url().as_str(),
                "noun": "link",
                "path": "/links",
                "github_url": link.url().as_str(),
                "link": true,
            });
        }
    };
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
        JobKind::Launch => "launch",
        JobKind::Delete => "delete",
        JobKind::Stop => "stop",
        JobKind::Bake => "bake",
        JobKind::Rebuild => "rebuild",
        JobKind::Build => "build",
        JobKind::Keep => "keep",
    }
}
