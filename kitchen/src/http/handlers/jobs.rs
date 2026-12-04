use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::actions::github;
use crate::actions::launch::LaunchTarget;
use crate::actions::pairing;
use crate::http::handlers::launch::target_props;
use crate::models::{BoxRecord, Job, JobLine, JobPhase, User};

/// The newest lines of a job's log that the page shows.
const LINES: u64 = 3000;

/// A job: its state, its log by phase and, for the launcher of a launch while the pairing link
/// is valid, the ways into the Box.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Page> {
    let job = Job::find(id).await?.or_abort(404)?;
    let is_starter = job.user_id == user.id;
    // The person who started a job sees it. Anyone else must be able to read the repository,
    // and a job of a repository they cannot read looks like no job.
    if !is_starter {
        let token = github::token(&session, &user)?;
        if !github::can_read(&token, &job.repository()?).await? {
            return Err(laravel::abort(404));
        }
    }

    let starter = User::find(job.user_id).await?.map(|user| user.login);
    let target = match BoxRecord::first_where(BoxRecord::machine.eq(&job.machine)).await? {
        Some(record) => record.target()?,
        None => LaunchTarget::from_words(job.repository()?, "repo", None)?,
    };
    let links = if is_starter { pairing::kept(job.id).await? } else { None };

    let phases = JobPhase::query()
        .filter(JobPhase::job_id.eq(job.id))
        .order_by(JobPhase::id.asc())
        .get()
        .await?;
    let mut lines = JobLine::query()
        .filter(JobLine::job_id.eq(job.id))
        .order_by(JobLine::id.desc())
        .limit(LINES)
        .get()
        .await?;
    lines.reverse();

    let now = Timestamp::from(laravel::now());
    let seconds = |from: Timestamp, to: Option<Timestamp>| to.unwrap_or(now).as_second() - from.as_second();
    let lines_of = |phase: Option<u64>| -> Vec<&str> {
        lines
            .iter()
            .filter(|line| line.job_phase_id == phase)
            .map(|line| line.text.as_str())
            .collect()
    };
    let phases: Vec<Value> = phases
        .iter()
        .map(|phase| {
            json!({
                "id": phase.id,
                "number": phase.number,
                "name": phase.name,
                "outcome": phase.outcome,
                "seconds": phase.ended_at.map(|ended| seconds(phase.started_at, Some(ended))),
                "lines": lines_of(Some(phase.id)),
            })
        })
        .collect();

    Ok(inertia::render(
        "Jobs/Show",
        props! {
            job => json!({
                "id": job.id,
                "kind": job.kind,
                "state": job.state,
                "machine": job.machine,
                "login": starter,
                "started_at": job.started_at.map(|at| at.to_string()),
                "seconds": job.started_at.map(|started| seconds(started, job.ended_at)),
                "exit": job.exit,
                "failure": job.failure,
            }),
            target => target_props(&target),
            phases => phases,
            notes => lines_of(None),
            links => links.map(|links| json!({
                "pairing_url": links.pairing_url,
                "thread_url": links.thread_url,
                "app_link": links.app_link,
                "minutes_left": links.minutes_left(),
                "hostname": links.hostname,
            })),
        },
    ))
}
