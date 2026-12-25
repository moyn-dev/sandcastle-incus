//! One run of Cleanup over the Boxes: read each Box, decide, and in act mode do what is due.

use laravel::auth::social::Token;
use laravel::model::{create, update};
use laravel::time::Timestamp;

use super::activity::{self, Seen};
use super::{Action, Facts, Outlook, Rules, decide};
use crate::actions::delete::{self, Started};
use crate::actions::jobs::{self, End, Start};
use crate::actions::sc::{self, MachineState, ScFailed};
use crate::actions::{github, github_app, repository_image, stop};
use crate::models::{
    Activity, BoxRecord, BoxWatch, CleanupMode, CleanupNote, CleanupRun, Job, JobKind, JobState, NoteKind, RunState,
    TargetState, User, Work,
};

/// Runs a started run to its end and records how it ended. The run never fails its queued job:
/// what went wrong is the run's own summary.
pub async fn run(run_id: u64, token: Option<Token>) -> laravel::Result<()> {
    let Some(run) = CleanupRun::find(run_id).await? else {
        return Ok(());
    };
    if run.state != RunState::Running {
        return Ok(());
    }

    match sweep(&run, token).await {
        Ok((state, summary)) => super::end(run.id, state, summary).await,
        Err(error) => {
            tracing::error!(run = run.id, %error, "cleanup run failed");
            super::fail(run.id, "The run failed. The Kitchen's log says why.").await
        }
    }
}

async fn sweep(run: &CleanupRun, token: Option<Token>) -> laravel::Result<(RunState, String)> {
    let rules = Rules::from_config()?;
    match sc::machines().await {
        Ok(_) => {}
        Err(error) if error.is::<ScFailed>() => {
            return Ok((RunState::Skipped, "Sandcastle did not list the Boxes.".to_owned()));
        }
        Err(error) => return Err(error),
    }
    let mut seen = 0;
    let mut did: Vec<NoteKind> = Vec::new();
    let ids: Vec<u64> = BoxRecord::query()
        .order_by(BoxRecord::machine.asc())
        .get()
        .await?
        .into_iter()
        .map(|record| record.id)
        .collect();
    for id in ids {
        // A run may take an hour, and `sc connect` starts a stopped Machine. So the record and
        // the Machine's state are read when the Box's turn comes, never from the run's start:
        // only a Box that runs now is asked anything.
        let Some(record) = BoxRecord::find(id).await? else {
            continue;
        };
        let machines = match sc::machines().await {
            Ok(machines) => machines,
            Err(error) if error.is::<ScFailed>() => {
                return Ok((
                    RunState::Checked,
                    summary(seen, &did) + " Sandcastle stopped listing the Boxes during the run.",
                ));
            }
            Err(error) => return Err(error),
        };
        let Some(machine) = machines.iter().find(|machine| machine.name == record.machine) else {
            continue;
        };
        // A Box with a launch, a stop or a delete going on is somebody's right now.
        if jobs::unfinished(&record.machine).await?.is_some() {
            continue;
        }
        // A Kitchen admin may turn Cleanup down while a run goes on. The next Box obeys.
        // Acting takes both: the run began in act mode, and that is still the mode.
        let mode = match (run.mode, super::mode().await?) {
            (_, CleanupMode::Off) => {
                return Ok((
                    RunState::Checked,
                    summary(seen, &did) + " Cleanup was turned off during the run.",
                ));
            }
            (CleanupMode::Act, CleanupMode::Act) => CleanupMode::Act,
            _ => CleanupMode::Report,
        };
        seen += 1;

        let running = machine.state == MachineState::Running;
        let watch = observe(&record, running, token.as_ref()).await?;
        let outlook = decide(&Facts::of(&record, Some(&watch), running), &rules);
        let Some(action) = outlook.due(Timestamp::from(laravel::now())) else {
            continue;
        };

        let done = match (mode, action) {
            (CleanupMode::Act, Action::Stop) => stop_box(&record, &outlook).await?,
            (CleanupMode::Act, Action::Delete) => delete_box(&record, &outlook).await?,
            (_, Action::Stop) => Some((NoteKind::WouldStop, outlook.why().to_owned())),
            (_, Action::Delete) => Some((NoteKind::WouldDelete, outlook.why().to_owned())),
        };
        if let Some((what, why)) = done {
            let (owner, repo) = record.owner_and_repo()?;
            create!(CleanupNote {
                cleanup_run_id: run.id,
                machine: &record.machine,
                owner: owner,
                repo: repo,
                what: what,
                why: why,
                created_at: laravel::now(),
            })
            .await?;
            did.push(what);
        }
    }

    let images = old_images(run.mode).await?;
    Ok((RunState::Checked, summary(seen, &did) + &images))
}

/// Removes the Repository images of repositories nobody launched for 30 days, in act mode, and
/// says so for the run's summary. A failure is a sentence, not the run's.
async fn old_images(began: CleanupMode) -> laravel::Result<String> {
    if !repository_image::enabled() {
        return Ok(String::new());
    }
    let act = began == CleanupMode::Act && super::mode().await? == CleanupMode::Act;
    let plural = |count: usize| if count == 1 { "" } else { "s" };

    Ok(match repository_image::remove_unlaunched(act).await {
        Ok(0) => String::new(),
        Ok(count) if act => format!(" {count} old Repository image{} removed.", plural(count)),
        Ok(count) => format!(" {count} old Repository image{} would be removed.", plural(count)),
        Err(error) => {
            tracing::warn!(%error, "cleanup could not look at the Repository images");
            " The Repository images were not looked at: Sandcastle did not answer.".to_owned()
        }
    })
}

fn summary(seen: usize, did: &[NoteKind]) -> String {
    let mut counts: Vec<(NoteKind, usize)> = Vec::new();
    for what in did {
        match counts.iter_mut().find(|(kind, _)| kind == what) {
            Some((_, count)) => *count += 1,
            None => counts.push((*what, 1)),
        }
    }
    let done: Vec<String> = counts
        .iter()
        .map(|(what, count)| format!("{count} {}", what.words()))
        .collect();

    format!(
        "{seen} {}: {}.",
        if seen == 1 { "Box" } else { "Boxes" },
        if done.is_empty() {
            "nothing to do".to_owned()
        } else {
            done.join(", ")
        }
    )
}

/// Reads what can be read of the Box now and keeps it as the Box's watch.
async fn observe(record: &BoxRecord, running: bool, token: Option<&Token>) -> laravel::Result<BoxWatch> {
    let now = Timestamp::from(laravel::now());
    let previous = BoxWatch::first_where(BoxWatch::machine.eq(&record.machine)).await?;
    let before = previous.as_ref().and_then(|watch| watch.active_at);

    let (activity, active_at, note) = if running {
        match activity::read(&record.name()?).await? {
            Seen::Working => (Activity::Working, Some(now), None),
            Seen::Last(last, note) => {
                let latest = [Some(record.launched_at), record.paired_at, before, last]
                    .into_iter()
                    .flatten()
                    .max()
                    .map(|at| at.min(now));
                (Activity::Idle, latest, note)
            }
            Seen::Unknown(why) => (Activity::Unknown, before, Some(why)),
        }
    } else {
        (Activity::Idle, before, None)
    };
    let seen_running_at = if running {
        Some(now)
    } else {
        previous.as_ref().and_then(|watch| watch.seen_running_at)
    };
    let target_state = target_state(record, token).await;
    if matches!(activity, Activity::Working | Activity::Idle) && running {
        super::forget_failed_readings(&record.machine).await?;
    }

    match previous {
        Some(mut watch) => {
            update!(watch {
                running: running,
                activity: activity,
                active_at: active_at,
                note: note,
                seen_running_at: seen_running_at,
                target_state: target_state,
                observed_at: now,
            })
            .await?;

            Ok(watch)
        }
        None => {
            create!(BoxWatch {
                machine: &record.machine,
                running: running,
                activity: activity,
                active_at: active_at,
                note: note,
                seen_running_at: seen_running_at,
                target_state: target_state,
                unreadable_count: 0_u32,
                observed_at: now,
            })
            .await
        }
    }
}

/// The state of the Box's issue or pull request, asked now: with the Kitchen's own GitHub App,
/// which a run nobody started has too, else with the token of the Kitchen admin who started the
/// run. `None` whenever it cannot be learned: no App, an App that is not installed on the
/// repository, a token that may not see it, or a GitHub that does not answer. Then the Box waits
/// the longer time.
async fn target_state(record: &BoxRecord, token: Option<&Token>) -> Option<TargetState> {
    let number = record.number?;
    let repository = record.target().ok()?.repository()?.clone();
    if let Ok(Ok(Some(status))) = github_app::target_status(&repository, number).await {
        return Some(status.state);
    }

    github::target_state(token?, &repository, number).await.ok().flatten()
}

/// Stops an idle Box as a stop job of its launcher's, so the job's page shows it and nothing
/// else runs on the Box meanwhile. `None`: the Box got busy and is left alone.
async fn stop_box(record: &BoxRecord, outlook: &Outlook) -> laravel::Result<Option<(NoteKind, String)>> {
    let Some(launcher) = User::find(record.user_id).await? else {
        return Ok(Some((
            NoteKind::StopFailed,
            "its launcher is not known any more".to_owned(),
        )));
    };
    let (owner, repo) = record.owner_and_repo()?;
    let job = match jobs::start(
        JobKind::Stop,
        &record.name()?,
        &owner,
        &repo,
        &launcher,
        record.audience(),
    )
    .await?
    {
        Start::Started(job) => job,
        Start::Busy(_) => return Ok(None),
    };
    if let Err(error) = stop::run(job.clone()).await {
        tracing::error!(machine = %record.machine, %error, "cleanup could not stop a Box");
        jobs::end(&job, End::failed(None, "The Kitchen could not stop the Box.")).await?;
    }

    let job = Job::find(job.id).await?.unwrap_or(job);
    if job.state != JobState::Done {
        return Ok(Some((
            NoteKind::StopFailed,
            job.failure.unwrap_or_else(|| "the stop did not end".to_owned()),
        )));
    }
    let work = BoxRecord::find(record.id)
        .await?
        .and_then(|record| record.work_since_launch());

    Ok(Some((
        NoteKind::Stopped,
        format!(
            "{}; {}",
            outlook.why(),
            match work {
                Some(Work::Clean) => "its work is pushed",
                Some(Work::NotPushed) => "it holds work that was not pushed, so it is kept",
                None => "whether its work is pushed is not known, so it is kept",
            }
        ),
    )))
}

/// Starts the delete of a stopped Box whose work was pushed when it stopped. The delete job
/// archives its sessions and asks for its work again before the Machine goes.
async fn delete_box(record: &BoxRecord, outlook: &Outlook) -> laravel::Result<Option<(NoteKind, String)>> {
    let Some(launcher) = User::find(record.user_id).await? else {
        return Ok(Some((
            NoteKind::DeleteFailed,
            "its launcher is not known any more".to_owned(),
        )));
    };

    Ok(match delete::start_for_cleanup(&launcher, record).await {
        Ok(Started::Deleting(job)) => Some((NoteKind::Deleting, format!("{}; job {}", outlook.why(), job.id))),
        Ok(Started::Busy(_)) => None,
        Err(error) => {
            tracing::error!(machine = %record.machine, %error, "cleanup could not start a delete");
            Some((
                NoteKind::DeleteFailed,
                "the Kitchen could not queue the delete".to_owned(),
            ))
        }
    })
}
