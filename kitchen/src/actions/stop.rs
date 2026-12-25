//! Stopping a Box, noting first whether its work is all pushed. The Box stops either way; the
//! note is what Cleanup reads before it may delete a stopped Box.

use laravel::model::update;
use laravel::prelude::*;

use crate::actions::job_log::JobLog;
use crate::actions::jobs::{self, End, Start};
use crate::actions::launch::BoxName;
use crate::actions::sc::{self, MachineState, ScFailed};
use crate::actions::session_capture;
use crate::jobs::StopBox;
use crate::models::{BoxRecord, Job, JobKind, PhaseOutcome, User, Work};

/// Every clone in the home, outside hidden directories and `node_modules`, and each of its
/// worktrees: a change or a file git does not track in a tree, a commit on a branch or under a
/// detached `HEAD` that no remote has, a stash, or a remote that is a path on this Box all count
/// as not pushed. So does anything git or `find` cannot answer. Run with `bash -s`: the script is
/// on stdin, so every command in it reads from `/dev/null`.
pub const WORK: &str = r#"dirty=
[ -d "$HOME" ] || dirty=1
found=$(find "$HOME" -mindepth 1 \( -name .git -print -prune \) -o \( \( -name '.?*' -o -name node_modules \) -prune \) 2>/dev/null </dev/null) || dirty=1
while IFS= read -r found_git; do
  [ -n "$found_git" ] || continue
  d=${found_git%/.git}
  # A remote on this Box goes with the Box, so what was pushed there is not pushed.
  urls=$(git -C "$d" config --get-regexp '^remote\..*\.url$' 2>/dev/null </dev/null)
  while read -r _ url; do
    [ -n "$url" ] || continue
    case $url in
      file://*) dirty=1 ;;
      *://*) ;;
      /*|.*|~*) dirty=1 ;;
      *:*) ;;
      *) dirty=1 ;;
    esac
  done <<<"$urls"
  ahead=$(git -C "$d" log --branches --not --remotes -1 --format=%h 2>&1 </dev/null) && [ -z "$ahead" ] || dirty=1
  stashed=$(git -C "$d" stash list 2>&1 </dev/null) && [ -z "$stashed" ] || dirty=1
  trees=$(git -C "$d" worktree list --porcelain 2>&1 </dev/null) || dirty=1
  while read -r key tree; do
    [ "$key" = worktree ] || continue
    changed=$(git -C "$tree" status --porcelain --untracked-files=all --ignore-submodules=none 2>&1 </dev/null) && [ -z "$changed" ] || dirty=1
    # A tree without a commit has no HEAD to ask about; its files show as changes above.
    git -C "$tree" rev-parse -q --verify HEAD >/dev/null 2>&1 </dev/null || continue
    loose=$(git -C "$tree" log HEAD --not --remotes -1 --format=%h 2>&1 </dev/null) && [ -z "$loose" ] || dirty=1
  done <<<"$trees"
done <<<"$found"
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

/// Notes on the Box's record whether its work is all pushed, keeps a capture of its sessions
/// when it can (#436), then stops its Machine. A Box that does not answer counts as not pushed;
/// a capture that fails holds up nothing. Whether this may run now is the caller's question:
/// it takes no job.
pub async fn stop(name: &BoxName) -> laravel::Result<Stopped> {
    let machines = sc::machines().await?;
    match machines.iter().find(|machine| machine.name == name.as_str()) {
        None => return Ok(Stopped::Gone),
        Some(machine) if machine.state == MachineState::Stopped => return Ok(Stopped::Already),
        Some(_) => {}
    }

    let work = check_work(name).await?;
    session_capture::before_stop(name).await;

    let stopped = sc::stop(name)?.run().await?;
    if !stopped.successful() {
        return Err(ScFailed {
            what: format!("Sandcastle did not stop {name}"),
            output: format!("{}{}", stopped.output(), stopped.error_output()),
        }
        .into());
    }
    sc::note(name.as_str(), Some(MachineState::Stopped)).await;

    Ok(Stopped::Now(work))
}

/// Asks the running Box whether its work is all pushed and notes the answer on its record. A Box
/// that does not answer counts as not pushed.
pub async fn check_work(name: &BoxName) -> laravel::Result<Work> {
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

    Ok(work)
}

/// Starts stopping a Box as a job of its own, so it does not run beside a launch or a delete.
/// `Err(job)` is the unfinished job in the way.
pub async fn start(user: &User, record: &BoxRecord) -> laravel::Result<Result<Job, Job>> {
    let (owner, repo) = record.owner_and_repo()?;
    let job = match jobs::start(JobKind::Stop, &record.name()?, &owner, &repo, user, record.audience()).await? {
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
    if jobs::begin(&job).await?.is_none() {
        return Ok(());
    }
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
