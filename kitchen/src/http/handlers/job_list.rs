use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::models::{Job, User};

/// How many of the newest jobs the page looks at.
const NEWEST: u64 = 500;

/// The jobs the person sees, running first, then the rest, newest first: their own, and those of
/// repositories they can read.
pub async fn index(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Page> {
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    let jobs = Job::query().order_by(Job::id.desc()).limit(NEWEST).get().await?;
    let mut seen = Vec::new();
    for job in jobs {
        if viewer.lists(job.user_id, &job.repository()?).await?.can_see() {
            seen.push(job);
        }
    }
    let starter_ids: Vec<u64> = seen.iter().map(|job| job.user_id).collect();
    let starters = User::query().filter(User::id.is_in(starter_ids)).get().await?;

    let now = Timestamp::from(laravel::now()).as_second();
    let row = |job: &Job| -> Value {
        json!({
            "id": job.id,
            "kind": job.kind,
            "state": job.state,
            "machine": job.machine,
            "repository": format!("{}/{}", job.owner, job.repo),
            "login": starters.iter().find(|user| user.id == job.user_id).map(|user| user.login.clone()),
            "started_at": job.started_at.map(|at| at.to_string()),
            "seconds": job.started_at.map(|started| job.ended_at.map_or(now, |ended| ended.as_second()) - started.as_second()),
        })
    };
    let (running, past): (Vec<&Job>, Vec<&Job>) = seen.iter().partition(|job| job.state.is_unfinished());

    Ok(inertia::render(
        "Jobs/Index",
        props! {
            running => running.into_iter().map(row).collect::<Vec<_>>(),
            past => past.into_iter().map(row).collect::<Vec<_>>(),
            github_error => viewer.github_error(),
        },
    ))
}
