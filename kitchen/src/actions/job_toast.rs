//! The toast that follows a person's running job from page to page. It follows the newest
//! unfinished job the person started, and shows how that job ended once.

use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::models::{Job, JobState};

const FOLLOWED: &str = "job_toast";

/// An unfinished job older than this was lost with its worker (`actions::jobs`), so the toast
/// stops following it.
const LOST_AFTER_MINUTES: i64 = 75;

/// The job the toast shows on this page: the person's newest unfinished job, else the job it
/// followed until it ended, once.
pub async fn followed(session: &Session, user_id: u64) -> laravel::Result<Option<Job>> {
    let unfinished = Job::query()
        .filter(
            Job::user_id.eq(user_id)
                & Job::state.is_in(JobState::UNFINISHED)
                & Job::created_at.gt(Timestamp::from(laravel::now()) - LOST_AFTER_MINUTES.minutes()),
        )
        .order_by(Job::id.desc())
        .first()
        .await?;
    if let Some(job) = unfinished {
        session.put(FOLLOWED, job.id);
        return Ok(Some(job));
    }

    let Some(id) = session.pull::<u64>(FOLLOWED) else {
        return Ok(None);
    };

    Ok(Job::find(id).await?.filter(|job| job.user_id == user_id))
}

/// The toast has shown how `job` ended, so the next page does not show it again.
pub fn shown(session: &Session, job: &Job) {
    if !job.state.is_unfinished() && session.get::<u64>(FOLLOWED) == Some(job.id) {
        session.forget(FOLLOWED);
    }
}

pub fn props(job: &Job) -> Value {
    json!({
        "id": job.id,
        "kind": job.kind,
        "state": job.state,
        "machine": job.machine,
    })
}
