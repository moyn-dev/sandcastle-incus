//! A Launch that waits for its Dockerfile image (#472, plan PR 13). A Launch that misses the
//! cache alias starts the repository's build job, or finds the one that runs (`dockerfile_rebuild`),
//! and returns its queue worker: the build runs on the queue `bakes`, and the Launch polls it with
//! a short delayed job, `jobs::AwaitDockerfileImage`, that holds a worker for a moment each time.
//!
//! Each poll copies the build's new log lines into the Launch's log, in the phase `image build`,
//! so the Launch's page shows the build as it goes. When the build is done the poll runs the
//! Launch again from its start, which finds the alias (a hit); when the build failed the Launch
//! fails with the build's sentence. A Launch's `box_jobs` row stays `running` all along, and its
//! `waits_for` names the build. The wait is bounded ([`WAIT_LIMIT_MINUTES`]), counted from the
//! first miss, and a wait whose polls stopped is given up by the scheduler ([`give_up_stalled`]).

use laravel::auth::social::Token;
use laravel::crypt;
use laravel::model::update;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use super::FirstThread;
use super::run;
use crate::actions::job_log::JobLog;
use crate::actions::jobs::{self, End};
use crate::actions::redact::Redactor;
use crate::jobs::AwaitDockerfileImage;
use crate::models::{BoxRecord, Job, JobLine, JobState, PhaseOutcome};

/// The time between two polls.
const POLL_SECONDS: i64 = 10;
/// How long a Launch waits for builds, from its first miss. Above a build job's two attempts
/// (`jobs::RebuildDockerfileImage`, 40 minutes each), so a build interrupted once still fits.
const WAIT_LIMIT_MINUTES: i64 = 90;
/// A wait none of whose polls began for this long has lost its poll: the scheduler ends it.
const STALLED_MINUTES: i64 = 10;
/// The lines one read of the build's log takes.
const LINES_PER_BATCH: u64 = 1000;

/// What a poll carries from the one before.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Waiting {
    /// The build job the Launch waits for.
    pub build: u64,
    /// When the Launch first missed; the wait is bounded from here.
    pub since: Timestamp,
    /// The ID of the last line of the build's log the Launch's log has.
    pub seen: u64,
}

/// What a Launch carries into its next attempt.
pub(super) struct Carried<'a> {
    pub token: &'a Token,
    pub thread: Option<FirstThread>,
    pub link_to_hub: Option<bool>,
    /// Not carried past a wait for an image: only a Launch without a Machine waits, and its T3 is new.
    pub update_t3: bool,
}

/// The Launch missed its image and `build` builds it: the Launch notes the build, opens the
/// phase `image build` and queues its first poll. It does not end.
pub(super) async fn enter(
    job: &Job,
    build: u64,
    since: Option<Timestamp>,
    carried: Carried<'_>,
    log: &mut JobLog,
) -> laravel::Result<()> {
    let jobs = Job::query().filter(Job::id.eq(job.id));
    update!(jobs { waits_for: Some(build) }).await?;
    log.begin(1, "image build").await?;
    log.say(format!(
        "Dockerfile image: waiting for build job {id} (/jobs/{id}); this Launch holds no worker of the Kitchen while it waits",
        id = build
    ))
    .await?;

    poll_later(
        job,
        Waiting {
            build,
            since: since.unwrap_or_else(|| Timestamp::from(laravel::now())),
            seen: 0,
        },
        carried,
    )
    .await
}

async fn poll_later(job: &Job, waiting: Waiting, carried: Carried<'_>) -> laravel::Result<()> {
    AwaitDockerfileImage {
        job: job.clone(),
        token: crypt::encrypt(carried.token.clone())?,
        thread: carried.thread,
        link_to_hub: carried.link_to_hub,
        waiting,
    }
    .dispatch()
    .delay(POLL_SECONDS.seconds())
    .await?;

    Ok(())
}

/// One poll of the build a Launch waits for.
pub async fn poll(
    job: Job,
    token: Token,
    thread: Option<FirstThread>,
    link_to_hub: Option<bool>,
    waiting: Waiting,
) -> laravel::Result<()> {
    // The claim, as every attempt's: it refuses a Launch that has ended, and notes the time from
    // which the Launch counts as lost, so a Launch that polls is never lost.
    if jobs::begin(&job).await?.is_none() {
        return Ok(());
    }
    let mut log = JobLog::reopen(&job).await?;
    if let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(&job.machine)).await?
        && let Ok(known) = Redactor::of_box(&record).await
    {
        log.redact_known(known);
    }
    // The state first, then the lines: a build that has ended has written all of them.
    let build = Job::find(waiting.build).await?;
    let state = build.as_ref().map(|build| build.state);
    let seen = copy_lines(waiting.build, waiting.seen, &mut log).await?;
    let carried = Carried {
        token: &token,
        thread,
        link_to_hub,
        update_t3: false,
    };

    match (build, state) {
        (Some(_), Some(state)) if state.is_unfinished() => {
            let waited = Timestamp::from(laravel::now()).duration_since(waiting.since);
            if waited.as_secs() > WAIT_LIMIT_MINUTES * 60 {
                return give_up(
                    &job,
                    &mut log,
                    format!(
                        "The Dockerfile image was not built within {WAIT_LIMIT_MINUTES} minutes (build job {}). \
                         The build goes on; launch again when it has ended, and the Launch takes its image. No Box \
                         was created.",
                        waiting.build
                    ),
                )
                .await;
            }
            poll_later(&job, Waiting { seen, ..waiting }, carried).await
        }
        (Some(_), Some(JobState::Done)) => {
            log.say(format!(
                "Dockerfile image: build job {} is done; the Launch goes on",
                waiting.build
            ))
            .await?;
            log.end(PhaseOutcome::Done).await?;
            stop_waiting(&job).await?;
            run::run_after_wait(job, carried, waiting).await
        }
        (build, _) => {
            let why = build
                .and_then(|build| build.failure)
                .unwrap_or_else(|| "the build job is gone.".to_owned());
            give_up(
                &job,
                &mut log,
                format!(
                    "The Dockerfile image could not be built (build job {}): {why} The Launch does not fall back to \
                     another image; no Box was created. Launch again once the default branch's Dockerfile is fixed.",
                    waiting.build
                ),
            )
            .await
        }
    }
}

/// Copies the build's log lines after `seen` into the Launch's log and answers the last one's ID.
/// It reads them in batches until none is left, so a build that ended has all its lines copied
/// before the Launch goes on or fails.
async fn copy_lines(build: u64, seen: u64, log: &mut JobLog) -> laravel::Result<u64> {
    let mut last = seen;
    loop {
        let lines = JobLine::query()
            .filter(JobLine::job_id.eq(build) & JobLine::id.gt(last))
            .order_by(JobLine::id.asc())
            .limit(LINES_PER_BATCH)
            .get()
            .await?;
        let full = lines.len() as u64 == LINES_PER_BATCH;
        for line in lines {
            log.say(&line.text).await?;
            last = line.id;
        }
        if !full {
            return Ok(last);
        }
    }
}

async fn stop_waiting(job: &Job) -> laravel::Result<()> {
    let jobs = Job::query().filter(Job::id.eq(job.id));
    update!(jobs { waits_for: None::<u64> }).await?;

    Ok(())
}

async fn give_up(job: &Job, log: &mut JobLog, failure: String) -> laravel::Result<()> {
    log.say(format!("!! {failure}")).await?;
    log.end(PhaseOutcome::Failed).await?;
    stop_waiting(job).await?;

    run::conclude(job, End::failed(None, failure)).await
}

/// Ends the Launches whose polls stopped: none began for [`STALLED_MINUTES`]. The scheduler runs
/// it every minute. A poll that comes after finds its Launch ended and does nothing.
pub async fn give_up_stalled() -> laravel::Result<u64> {
    let before = Timestamp::from(laravel::now()) - STALLED_MINUTES.minutes();
    let stalled = Job::query()
        .filter(
            Job::state.is_in(JobState::UNFINISHED)
                & Job::waits_for.is_not_null()
                & (Job::attempt_started_at.is_null() | Job::attempt_started_at.lt(before)),
        )
        .get()
        .await?;
    let mut ended = 0;
    for job in stalled {
        let failure = format!(
            "The Kitchen lost this Launch's wait for its Dockerfile image (build job {}). Launch again: the build goes \
             on, and the next Launch takes its image.",
            job.waits_for.unwrap_or_default()
        );
        stop_waiting(&job).await?;
        run::conclude(&job, End::failed(None, failure)).await?;
        ended += 1;
    }

    Ok(ended)
}
