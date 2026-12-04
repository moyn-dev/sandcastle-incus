//! Stopping a Box, noting first whether its work is all pushed. The Box stops either way; the
//! note is what Cleanup reads before it may delete a stopped Box.

use laravel::model::update;
use laravel::prelude::*;

use crate::actions::job_log::JobLog;
use crate::actions::jobs::{self, End, Start};
use crate::actions::launch::BoxName;
use crate::actions::sc::{self, MachineState, ScFailed};
use crate::jobs::StopBox;
use crate::models::{BoxRecord, Job, JobKind, PhaseOutcome, User, Work};

/// Every clone under `~/*/` and each of its worktrees: commits on a branch that no remote has, or
/// changes in a tree. Anything git cannot answer counts as not pushed. Run with `bash -s`.
const WORK: &str = r#"dirty=
for d in "$HOME"/*/; do
  [ -e "$d.git" ] || continue
  ahead=$(git -C "$d" log --branches --not --remotes -1 --format=%h 2>&1) && [ -z "$ahead" ] || dirty=1
  trees=$(git -C "$d" worktree list --porcelain 2>&1) || dirty=1
  while read -r key tree; do
    [ "$key" = worktree ] || continue
    changed=$(git -C "$tree" status --porcelain 2>&1) && [ -z "$changed" ] || dirty=1
  done <<EOF
$trees
EOF
done
if [ -n "$dirty" ]; then echo "Work: not pushed"; else echo "Work: clean"; fi
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// It ran and is stopped now, with what was found of its work.
    Now(Work),
    /// It was stopped already; the last note stands.
    Already,
    /// Sandcastle lists no such Machine.
    Gone,
}

/// Notes on the Box's record whether its work is all pushed, then stops its Machine. A Box
/// that does not answer counts as not pushed. Whether this may run now is the caller's question:
/// it takes no job.
pub async fn stop(name: &BoxName) -> laravel::Result<Stopped> {
    let machines = sc::machines().await?;
    match machines.iter().find(|machine| machine.name == name.as_str()) {
        None => return Ok(Stopped::Gone),
        Some(machine) if machine.state == MachineState::Stopped => return Ok(Stopped::Already),
        Some(_) => {}
    }

    let work = match sc::connect(name, "bash -s")?
        .input(WORK)
        .timeout(2.minutes())
        .run()
        .await
    {
        Ok(result) if result.successful() && result.output().lines().any(|line| line.trim() == "Work: clean") => {
            Work::Clean
        }
        _ => Work::NotPushed,
    };
    update!(BoxRecord::query().filter(BoxRecord::machine.eq(name.as_str())) {
        work: work,
        work_checked_at: laravel::now(),
    })
    .await?;

    let stopped = sc::stop(name)?.run().await?;
    if !stopped.successful() {
        return Err(ScFailed {
            what: format!("Sandcastle did not stop {name}"),
            output: format!("{}{}", stopped.output(), stopped.error_output()),
        }
        .into());
    }

    Ok(Stopped::Now(work))
}

/// Starts stopping a Box as a job of its own, so it does not run beside a launch or a delete.
/// `Err(job)` is the unfinished job in the way.
pub async fn start(user: &User, record: &BoxRecord) -> laravel::Result<Result<Job, Job>> {
    let job = match jobs::start(JobKind::Stop, &record.name()?, &record.owner, &record.repo, user).await? {
        Start::Started(job) => job,
        Start::Busy(job) => return Ok(Err(job)),
    };
    if let Err(error) = (StopBox { job: job.clone() }).dispatch().await {
        jobs::end(&job, End::failed(None, "The Kitchen could not queue the stop.")).await?;
        return Err(error);
    }

    Ok(Ok(job))
}

/// The queued stop: `stop`, with what it found in the job's log.
pub async fn run(job: Job) -> laravel::Result<()> {
    let Some(job) = Job::find(job.id).await? else {
        return Ok(());
    };
    if !job.state.is_unfinished() {
        return Ok(());
    }
    jobs::begin(&job).await?;
    let name: BoxName = job.machine.parse()?;

    let mut log = JobLog::open(&job);
    log.begin(1, "stop").await?;
    match stop(&name).await {
        Ok(stopped) => {
            log.say(match stopped {
                Stopped::Now(Work::Clean) => "Work: clean. Stopped.",
                Stopped::Now(Work::NotPushed) => "Work: not pushed, or the Box did not say. Stopped.",
                Stopped::Already => "stopped already",
                Stopped::Gone => "not on Sandcastle",
            })
            .await?;
            log.end(PhaseOutcome::Done).await?;
            jobs::end(&job, End::done()).await?;
        }
        Err(error) => {
            let Some(failed) = error.downcast_ref::<ScFailed>() else {
                return Err(error);
            };
            log.say(&failed.what).await?;
            log.say(&failed.output).await?;
            log.end(PhaseOutcome::Failed).await?;
            jobs::end(&job, End::failed(None, "Sandcastle did not stop the Box.")).await?;
        }
    }

    Ok(())
}
