use std::collections::HashMap;

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{Job, JobLine, JobPhase, User};

/// The most lines one answer carries. `sc` asks again with the last id it got.
const LINES: u64 = 500;

#[laravel::query]
pub struct After {
    #[default]
    after: u64,
}

/// A job as `sc` follows it: its state, its phases, and its stored lines after `after`. Only the
/// person who started it sees it.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<u64>,
    Query(after): Query<After>,
) -> laravel::Result<Json<Value>> {
    let job = Job::find(id).await?.or_abort(404)?;
    if job.user_id != user.id {
        return Err(laravel::abort(404));
    }

    let phases = JobPhase::query()
        .filter(JobPhase::job_id.eq(job.id))
        .order_by(JobPhase::id.asc())
        .get()
        .await?;
    let lines = JobLine::query()
        .filter(JobLine::job_id.eq(job.id) & JobLine::id.gt(after.after))
        .order_by(JobLine::id.asc())
        .limit(LINES)
        .get()
        .await?;
    let numbers: HashMap<u64, u32> = phases.iter().map(|phase| (phase.id, phase.number)).collect();

    Ok(Json(json!({
        "id": job.id,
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
    })))
}
