use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::jobs;
use crate::http::cli_json;
use crate::models::{Job, JobLine, JobPhase, User};

/// The most lines one answer carries. `sc` asks again with the last id it got.
const LINES: u64 = 500;

#[laravel::query]
pub struct After {
    #[default]
    after: u64,
}

/// A job as `sc` follows it: its kind, its state, its phases, and its stored lines after `after`.
/// The people who see the job's page see it (`jobs::visible`). `sc` polls this, so it writes no
/// table.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<u64>,
    Query(after): Query<After>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let token = cli_json::token(&request).await?;
    let job = jobs::visible(cli_json::source(&token), &user, id).await?;

    let mut answer = log_without_pairing_links(&job, after.after).await?;
    if let Some(links) = jobs::starters_links(&user, &job).await? {
        answer["links"] = links.shown();
    }

    Ok(Json(answer))
}

pub(super) async fn log_without_pairing_links(job: &Job, after: u64) -> laravel::Result<Value> {
    let phases = JobPhase::query()
        .filter(JobPhase::job_id.eq(job.id))
        .order_by(JobPhase::id.asc())
        .get()
        .await?;
    let lines = JobLine::query()
        .filter(JobLine::job_id.eq(job.id) & JobLine::id.gt(after))
        .order_by(JobLine::id.asc())
        .limit(LINES)
        .get()
        .await?;
    let numbers: HashMap<u64, u32> = phases.iter().map(|phase| (phase.id, phase.number)).collect();

    let answer = json!({
        "id": job.id,
        "kind": job.kind,
        "state": job.state,
        "machine": job.machine,
        "exit": job.exit,
        "failure": job.failure,
        "phases": phases.iter().map(|phase| json!({
            "n": phase.number,
            "name": phase.name,
            "outcome": phase.outcome,
        })).collect::<Vec<_>>(),
        "lines": lines.iter().map(|line| json!({
            "id": line.id,
            "phase": line.job_phase_id.and_then(|phase| numbers.get(&phase)),
            "text": line.text,
        })).collect::<Vec<_>>(),
    });

    Ok(answer)
}
