//! Starting and ending a `Job`. One launch or delete runs per Box at a time: the unique index on
//! unfinished `box_jobs` rows per Machine name is the claim, so a second start is refused by the
//! database, whichever process asks.

use laravel::db::{self, Condition};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::actions::boxes::Audience;
use crate::actions::github::GitHubSource;
use crate::actions::launch::BoxName;
use crate::actions::pairing::{self, PairingLinks};
use crate::actions::sc;
use crate::actions::visibility::Viewer;
use crate::models::{BoxRecord, Job, JobKind, JobState, User};

/// An unfinished job is taken for lost when it was created this long ago and no attempt of it
/// began since, so a Box cannot stay claimed for good after a crash between recording a job and
/// queueing it, or after the queue lost a job with its worker.
///
/// The count is from the latest attempt and not from the job's creation or its first attempt,
/// because the queue bounds neither the wait before an attempt nor the one between two. It
/// bounds an attempt: the worker drops it at the queued job's `timeout`, 40 minutes at most (a
/// build of a Dockerfile image, #472), and the `sc` it waits for is killed with it. So a job that
/// is given up has had no worker for an hour, and nothing of it can write to the Box beside the
/// job that takes its place. A Launch that waits for its image's build polls, and each poll is
/// an attempt, so it is not lost while it waits.
/// `every_attempt_ends_long_before_its_job_is_given_up_as_lost` holds the two numbers together.
const LOST_AFTER_MINUTES: i64 = 105;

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
///
/// `audience` is who the job is for, from what the caller knows: a first Launch has no record yet,
/// and a Box for a link is its launcher's alone from that job on. A record that is its launcher's
/// alone makes the job so whatever `audience` says.
pub async fn start(
    kind: JobKind,
    machine: &BoxName,
    owner: &str,
    repo: &str,
    user: &User,
    audience: Audience,
) -> laravel::Result<Start> {
    give_up_lost(machine).await?;
    // A job of a Box that is its launcher's alone is too, and stays so when the Box is gone.
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine.as_str())).await?;
    let launcher_alone =
        !audience.admits_others() || record.as_ref().is_some_and(|record| !record.audience().admits_others());

    let created = create!(Job {
        kind: kind,
        machine: machine.as_str(),
        box_id: record.map(|record| record.id),
        user_id: user.id,
        owner: owner,
        repo: repo,
        state: JobState::Queued,
        launcher_alone: launcher_alone,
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

/// From now on the job and its log are for its Box's launcher alone. A Launch says so before it
/// logs a word about a sibling repository.
pub async fn keep_for_launcher(job: &Job) -> laravel::Result<()> {
    let jobs = Job::query().filter(Job::id.eq(job.id));
    update!(jobs { launcher_alone: true }).await?;

    Ok(())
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
    if job.user_id != user.id
        && !Viewer::new(source, user)
            .sees(job.user_id, job.audience(), job.repository()?.as_ref())
            .await?
    {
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

    pairing::kept(job.id, &job.machine).await
}

/// Which attempt of a job has begun.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Begun {
    First,
    /// An attempt before this one was interrupted.
    Again,
}

/// Claims the job for an attempt that begins now: marks it as running and notes the time, from
/// which [`LOST_AFTER_MINUTES`] count. `None` when the job has ended or is gone, as when it was
/// given up as lost while it waited in the queue: the attempt must not run then, another job may
/// hold the Box.
///
/// Each statement decides by the row as it is, not by a read before it, so beside `start` giving
/// the job up either the job is failed first and nothing begins, or the time is noted first and
/// the job is not lost.
pub async fn begin(job: &Job) -> laravel::Result<Option<Begun>> {
    let first = update!(Job::query().filter(Job::id.eq(job.id) & Job::state.eq(JobState::Queued)) {
        state: JobState::Running,
        started_at: laravel::now(),
        attempt_started_at: laravel::now(),
    })
    .await?;
    if first > 0 {
        return Ok(Some(Begun::First));
    }
    let again = update!(Job::query().filter(Job::id.eq(job.id) & Job::state.eq(JobState::Running)) {
        attempt_started_at: laravel::now(),
    })
    .await?;

    Ok((again > 0).then_some(Begun::Again))
}

/// Ends the job and frees its Box. A job that has ended stays as it ended, so the `failed` hook
/// of a queued job may call this after the work itself did. Returns whether this call ended it.
///
/// A launch, stop or delete that is done changed its Machine, so the Machines are listed first:
/// the Dashboard, which shows the kept listing ([`sc::kept`]), then does not show the Box as it
/// was before the job. One that failed may have stopped before Sandcastle, which it then does not
/// ask; the `t3-attention` tick lists the Machines within 15 seconds. Sandcastle failing to
/// answer does not keep the job from ending.
pub async fn end(job: &Job, end: End) -> laravel::Result<bool> {
    if end.state == JobState::Done && matches!(job.kind, JobKind::Launch | JobKind::Stop | JobKind::Delete) {
        let _ = sc::machines().await;
    }
    let ended = update!(Job::query().filter(Job::id.eq(job.id) & Job::state.is_in(JobState::UNFINISHED)) {
        state: end.state,
        exit: end.exit,
        failure: end.failure,
        ended_at: laravel::now(),
    })
    .await?;

    Ok(ended > 0)
}

/// Holds for an unfinished job that is lost ([`LOST_AFTER_MINUTES`]). A job without an attempt
/// counts from its creation: it waits in the queue, or it never got there.
pub fn lost() -> Condition {
    let before = Timestamp::from(laravel::now()) - LOST_AFTER_MINUTES.minutes();

    Job::state.is_in(JobState::UNFINISHED)
        & Job::created_at.lt(before)
        & (Job::attempt_started_at.is_null() | Job::attempt_started_at.lt(before))
}

async fn give_up_lost(machine: &BoxName) -> laravel::Result<()> {
    update!(Job::query().filter(Job::machine.eq(machine.as_str()) & lost()) {
        state: JobState::Failed,
        failure: "The Kitchen lost track of this job. Start it again: a second run repairs the Box.",
        ended_at: laravel::now(),
    })
    .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use laravel::queue::Job as Queued;

    use super::LOST_AFTER_MINUTES;
    use crate::jobs::{
        AwaitDockerfileImage, BakeRepositoryImage, DeleteBox, DeleteIdleBox, KeepLinkBox, LaunchBox, LaunchLinkBox,
        RebuildDockerfileImage, ReconcileWorkstationLinks, StopBox,
    };

    /// The queue worker drops an attempt at its job's timeout, and that is what ends the work of
    /// a job before it is given up as lost. A job without a timeout, or with one near the limit,
    /// would still run when the next job claims its Box. Half the limit leaves room for a clock
    /// that is set while an attempt runs.
    #[test]
    fn every_attempt_ends_long_before_its_job_is_given_up_as_lost() {
        let lost_after = Duration::from_secs(LOST_AFTER_MINUTES.unsigned_abs() * 60);
        let timeouts = [
            ("LaunchBox", LaunchBox::options().timeout),
            ("LaunchLinkBox", LaunchLinkBox::options().timeout),
            ("KeepLinkBox", KeepLinkBox::options().timeout),
            ("AwaitDockerfileImage", AwaitDockerfileImage::options().timeout),
            ("DeleteBox", DeleteBox::options().timeout),
            ("DeleteIdleBox", DeleteIdleBox::options().timeout),
            ("StopBox", StopBox::options().timeout),
            ("BakeRepositoryImage", BakeRepositoryImage::options().timeout),
            ("RebuildDockerfileImage", RebuildDockerfileImage::options().timeout),
            (
                "ReconcileWorkstationLinks",
                ReconcileWorkstationLinks::options().timeout,
            ),
        ];

        for (job, timeout) in timeouts {
            let timeout = Duration::from(timeout.unwrap_or_else(|| panic!("{job} has no timeout")));
            assert!(
                timeout * 2 <= lost_after,
                "{job} runs for up to {timeout:?} and is given up as lost after {lost_after:?}"
            );
        }
    }
}
