//! The toast that follows a person's running job from page to page. It follows the newest
//! unfinished job the person started, and shows how that job ended once.

use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::jobs;
use crate::models::{Job, JobState};

const FOLLOWED: &str = "job_toast";

/// The job the toast shows on this page: the person's newest unfinished job, else the job it
/// followed until it ended, once.
pub async fn followed(session: &Session, user_id: u64) -> laravel::Result<Option<Job>> {
    let unfinished = Job::query()
        // A job that was lost with its worker stays unfinished until the next start for its Box.
        .filter(Job::user_id.eq(user_id) & Job::state.is_in(JobState::UNFINISHED) & !jobs::lost())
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
