//! Starting and ending a `Job`. One launch or delete runs per Box at a time: the unique index on
//! unfinished `box_jobs` rows per Machine name is the claim, so a second start is refused by the
//! database, whichever process asks.

use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::actions::github::GitHubSource;
use crate::actions::launch::BoxName;
use crate::actions::pairing::{self, PairingLinks};
use crate::actions::visibility::Viewer;
use crate::models::{Job, JobKind, JobState, User};

/// A job that neither ran nor ended for this long is taken for lost, so a Box cannot stay
/// claimed for good after a crash between recording a job and queueing it. It is longer than
/// every attempt of the longest job (`jobs::LaunchBox`: two attempts of 30 minutes).
const LOST_AFTER_MINUTES: i64 = 75;

pub enum Start {
    Started(Job),
    /// The Box has an unfinished job already.
    Busy(Job),
}

/// How a job ended.
pub struct End {
    pub state: JobState,
    pub exit: Option<i64>,
    pub failure: Option<String>,
}

impl End {
    pub fn done() -> Self {
        Self {
            state: JobState::Done,
            exit: Some(0),
            failure: None,
        }
    }

    pub fn failed(exit: Option<i64>, failure: impl Into<String>) -> Self {
        Self {
            state: JobState::Failed,
            exit,
            failure: Some(failure.into()),
        }
    }
}

/// Records a job for a Box and claims the Box for it. Dispatch the queued work after this
/// returns `Started`, and end the job if the dispatch fails.
pub async fn start(kind: JobKind, machine: &BoxName, owner: &str, repo: &str, user: &User) -> laravel::Result<Start> {
    give_up_lost(machine).await?;

    let created = create!(Job {
        kind: kind,
        machine: machine.as_str(),
        user_id: user.id,
        owner: owner,
        repo: repo,
        state: JobState::Queued,
    })
    .await;
    match created {
        Ok(job) => Ok(Start::Started(job)),
        Err(error) if db::is_unique_violation(&error) => match unfinished(machine.as_str()).await? {
            Some(job) => Ok(Start::Busy(job)),
            // It ended between the refusal and the look: the next try gets through.
            None => Err(laravel::abort_with(409, "The Box was busy a moment ago. Try again.")),
        },
        Err(error) => Err(error),
    }
}

/// The Box's unfinished job, if it has one.
pub async fn unfinished(machine: &str) -> laravel::Result<Option<Job>> {
    Job::first_where(Job::machine.eq(machine) & Job::state.is_in(JobState::UNFINISHED)).await
}

/// The job, for its starter and for anyone who sees what was started in its repository
/// ([`Viewer::sees`]). To anyone else there is no such job: a `404`. The starter is asked for no
/// GitHub token.
pub async fn visible(source: GitHubSource<'_>, user: &User, id: u64) -> laravel::Result<Job> {
    let job = Job::find(id).await?.or_abort(404)?;
    if job.user_id != user.id && !Viewer::new(source, user).sees(job.user_id, &job.repository()?).await? {
        return Err(laravel::abort(404));
    }

    Ok(job)
}

/// The ways into the Box that a launch printed, for the person who started it, while the pairing
/// link is valid. A pairing link is a way into the Box, so nobody else gets it.
pub async fn starters_links(user: &User, job: &Job) -> laravel::Result<Option<PairingLinks>> {
    if job.user_id != user.id {
        return Ok(None);
    }

    pairing::kept(job.id).await
}

/// Marks the job as running. A second attempt of the same job finds it running already.
pub async fn begin(job: &Job) -> laravel::Result<()> {
    update!(Job::query().filter(Job::id.eq(job.id) & Job::state.eq(JobState::Queued)) {
        state: JobState::Running,
        started_at: laravel::now(),
    })
    .await?;

    Ok(())
}

/// Ends the job and frees its Box. A job that has ended stays as it ended, so the `failed` hook
/// of a queued job may call this after the work itself did. Returns whether this call ended it.
pub async fn end(job: &Job, end: End) -> laravel::Result<bool> {
    let ended = update!(Job::query().filter(Job::id.eq(job.id) & Job::state.is_in(JobState::UNFINISHED)) {
        state: end.state,
        exit: end.exit,
        failure: end.failure,
        ended_at: laravel::now(),
    })
    .await?;

    Ok(ended > 0)
}

async fn give_up_lost(machine: &BoxName) -> laravel::Result<()> {
    let before = Timestamp::from(laravel::now()) - LOST_AFTER_MINUTES.minutes();
    update!(Job::query().filter(
        Job::machine.eq(machine.as_str()) & Job::state.is_in(JobState::UNFINISHED) & Job::created_at.lt(before)
    ) {
        state: JobState::Failed,
        failure: "The Kitchen lost track of this job. Start it again: a second run repairs the Box.",
        ended_at: laravel::now(),
    })
    .await?;

    Ok(())
}
