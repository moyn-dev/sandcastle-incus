//! `launch_box` from a Workstation's MCP access (ADR-0009, decision 19): the target must be what
//! the person's rules give this Workstation, a Box the person has for it must be this
//! Workstation's, launching must be switched on, and the Workstation must be under its limit of
//! running or launching Boxes. The limit is counted and the Box claimed in one write transaction.

use laravel::auth::social::Token;
use laravel::db;

use crate::actions::cli::{self, CliLaunch};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, Repository};
use crate::actions::jobs::{self, End};
use crate::actions::launch::{
    self, Checked, FirstThread, KitchenSetup, LaunchTarget, Refusal, SiblingName, Siblings, TargetKind, Via, Which,
};
use crate::actions::sc::{self, MachineState};
use crate::actions::workstation_links::Owned;
use crate::models::{BoxRecord, Job, User, Workstation};

const SWITCHED_OFF: &str = "Launching is switched off for this Workstation's MCP access. The person switches it on in Settings, on the Workstation's row.";

const NOT_QUEUED: &str = "The Kitchen could not queue the launch. Try again.";

const NOT_LISTED: &str =
    "Sandcastle did not list the Boxes, so the Kitchen cannot count this Workstation's. Try again.";

/// Why a Launch that a Workstation's MCP access started stops in its job.
pub const JOB_STOPPED: &str = "The Workstation whose MCP access started this Launch was removed, or launching is switched off for it, so the Launch stops. Nothing was created or changed.";

/// Launches `target` for the person as `workstation`'s agents asked, or refuses with a sentence.
pub async fn launch(
    user: &User,
    workstation: &Workstation,
    target: LaunchTarget,
    thread: Option<FirstThread>,
    which: &Which,
) -> laravel::Result<CliLaunch> {
    if !workstation.mcp_launch {
        return Err(laravel::abort_with(403, SWITCHED_OFF));
    }
    let token = match GitHubSource::Mcp.token(user).await {
        Ok(token) => token,
        Err(error) if error.is::<GitHubTokenNeeded>() => return Ok(CliLaunch::NeedsGitHub),
        Err(error) => return Err(error),
    };
    let typed_repository = target.repository.clone();
    let checked = match cli::check(&token, user, target, which).await {
        Ok(Ok(checked)) => checked,
        // The request ID made a Box for another target: one of another Workstation, maybe, so
        // the answer is the one a target outside this Workstation gets.
        Ok(Err(Refusal::RequestElsewhere(_))) => return Err(elsewhere(&typed_repository)),
        Ok(Err(refusal)) => return Ok(CliLaunch::Refused(refusal)),
        Err(error) if error.is::<GitHubTokenNeeded>() => return Ok(CliLaunch::NeedsGitHub),
        Err(error) => return Err(error),
    };
    let repository = &checked.target.repository;
    // The rules match GitHub's name for the repository and its id, never the typed name.
    let Some((resolved, _)) = github::resolve(&token, repository).await? else {
        return Ok(CliLaunch::Refused(Refusal::NotFound));
    };
    let gives_here = |owned: &Owned| {
        owned
            .automatic(user.id, &resolved)
            .is_some_and(|given| given.id == workstation.id)
    };
    let owned = Owned::of(user.id).await?;
    if !gives_here(&owned) {
        return Err(elsewhere(repository));
    }
    let existing = existing(user, &checked, which).await?;
    if !all_here(&owned, workstation, &existing) {
        return Err(elsewhere(repository));
    }
    if let Some(launched) = cli::launched(user, &checked.target, which).await? {
        return Ok(cli::keeping_threads(launched, thread.is_some()));
    }
    let counted = counted_siblings(&token, &checked).await?;
    if let Some(sibling) = sibling_elsewhere(&token, user.id, workstation.id, repository, counted.iter()).await? {
        return Err(sibling_refused(&sibling, repository));
    }
    let running: Vec<String> = match sc::machines().await {
        Ok(machines) => machines
            .into_iter()
            .filter(|machine| machine.state == MachineState::Running)
            .map(|machine| machine.name)
            .collect(),
        Err(_) => return Err(laravel::abort_with(503, NOT_LISTED)),
    };

    let with_thread = thread.is_some();
    let claimed = std::sync::Mutex::new(None);
    let counted = db::transaction(async |_| {
        // The first statement writes, so SQLite's write lock is held before the count is read:
        // launches that arrive together are counted one after the other.
        let (id, user_id) = (workstation.id, user.id);
        let bumped =
            db::query!("UPDATE workstations SET launch_seq = launch_seq + 1 WHERE id = {id} AND user_id = {user_id}")
                .update()
                .await?;
        if bumped == 0 {
            return Err(laravel::abort_with(403, SWITCHED_OFF));
        }
        let Some(now) = Workstation::find(workstation.id).await? else {
            return Err(laravel::abort_with(403, SWITCHED_OFF));
        };
        if !now.mcp_launch {
            return Err(laravel::abort_with(403, SWITCHED_OFF));
        }
        let owned = Owned::of(user.id).await?;
        if !gives_here(&owned) {
            return Err(elsewhere(repository));
        }
        let existing = self::existing(user, &checked, which).await?;
        if !all_here(&owned, &now, &existing) {
            return Err(elsewhere(repository));
        }
        let (busy, adds) = busy_boxes(&owned, &now, &existing, &running).await?;
        #[cfg(feature = "testing")]
        pause::counted().await;
        if adds && busy >= now.box_limit.max(0) as u64 {
            return Err(laravel::abort_with(
                409,
                format!(
                    "This Workstation has {busy} Boxes running or launching, its limit of {}. Stop one, or the person raises the limit in Settings.",
                    now.box_limit
                ),
            ));
        }

        let started = launch::start_as(user, &token, &checked, thread, Via::Workstation(&now), false).await?;
        if let Ok(started) = &started
            && started.started
        {
            *claimed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(started.job.clone());
        }
        Ok(started)
    })
    .await;
    let started = match counted {
        Ok(started) => started,
        // The dispatch waits for the commit, so its failure comes after the job row is there:
        // end the job, or it stays queued, busy and counted, until it is given up as lost.
        Err(error) if error.is::<db::AfterCommitError>() => {
            if let Some(job) = claimed.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()) {
                jobs::end(&job, End::failed(None, NOT_QUEUED)).await?;
            }
            return Err(laravel::abort_with(503, NOT_QUEUED));
        }
        Err(error) => return Err(error),
    };

    Ok(match started {
        Err(Refusal::RequestElsewhere(_)) => return Err(elsewhere(repository)),
        Err(refusal) => CliLaunch::Refused(refusal),
        Ok(started) => {
            let launched = cli::under_way(
                &started.job,
                started.job.machine.parse()?,
                checked.target,
                started.found,
                started.started,
            );
            if started.started {
                launched
            } else {
                cli::keeping_threads(launched, with_thread)
            }
        }
    })
}

/// The person's records this Launch would act on: the Box `check` picked, and for a first Box of
/// an issue also the pull request's, which [`cli::launched`] may answer with.
async fn existing(user: &User, checked: &Checked, which: &Which) -> laravel::Result<Vec<BoxRecord>> {
    let mut names = vec![checked.name.clone()];
    if *which == Which::First
        && let TargetKind::Issue(number) = checked.target.kind
    {
        let pull = LaunchTarget {
            repository: checked.target.repository.clone(),
            kind: TargetKind::PullRequest(number),
        };
        names.extend(launch::box_name(&user.login, &pull).ok());
    }
    let mut records = Vec::new();
    for name in &names {
        records.extend(BoxRecord::of(user, name).await?);
    }
    if let Which::Another(Some(key)) = which {
        records.extend(BoxRecord::by_request(user, key).await?);
    }

    Ok(records)
}

fn all_here(owned: &Owned, workstation: &Workstation, records: &[BoxRecord]) -> bool {
    records
        .iter()
        .all(|record| owned.resolve(record).is_some_and(|own| own.id == workstation.id))
}

/// How many of this Workstation's Boxes have an unfinished job or run, as the Launch's own
/// `sc ls` listed them, and whether this Launch adds one: it does unless the Box it acts on is
/// one of them already.
async fn busy_boxes(
    owned: &Owned,
    workstation: &Workstation,
    launched: &[BoxRecord],
    running: &[String],
) -> laravel::Result<(u64, bool)> {
    let records = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(workstation.user_id))
        .get()
        .await?;
    let (mut busy, mut adds) = (0, true);
    for record in records {
        if !owned.resolve(&record).is_some_and(|own| own.id == workstation.id) {
            continue;
        }
        if running.contains(&record.machine) || jobs::unfinished(&record.machine).await?.is_some() {
            busy += 1;
            if launched.iter().any(|other| other.id == record.id) {
                adds = false;
            }
        }
    }

    Ok((busy, adds))
}

/// The sibling repositories a Launch of the checked target would ask for: those of the branch's
/// `kitchen-setup.toml` that the default branch's file names too, as the job counts them.
async fn counted_siblings(token: &Token, checked: &Checked) -> laravel::Result<Siblings> {
    let repository = &checked.target.repository;
    let on_branch = checked.target.kind != TargetKind::Repository
        && github::branch_exists(token, repository, &checked.branch).await?;
    let read = |text: Option<String>| {
        text.and_then(|text| KitchenSetup::parse_branch(&text).ok())
            .map(|read| read.setup.siblings)
            .unwrap_or_default()
    };
    let default = read(github::file(token, repository, "kitchen-setup.toml", None).await?);
    if !on_branch {
        return Ok(default);
    }
    let branch = match github::file(token, repository, "kitchen-setup.toml", Some(&checked.branch)).await? {
        Some(text) => read(Some(text)),
        None => return Ok(default),
    };

    Ok(branch.also_in(&default).0)
}

/// The first sibling repository GitHub knows that the person's rules give elsewhere than
/// Workstation `workstation_id`, by GitHub's id and name for it.
pub async fn sibling_elsewhere(
    token: &Token,
    user_id: u64,
    workstation_id: u64,
    repository: &Repository,
    siblings: impl Iterator<Item = &SiblingName>,
) -> laravel::Result<Option<String>> {
    let owned = Owned::of(user_id).await?;
    for sibling in siblings {
        let Ok(named) = format!("{}/{}", repository.owner(), sibling.as_str()).parse::<Repository>() else {
            continue;
        };
        let Some((resolved, _)) = github::resolve(token, &named).await? else {
            continue;
        };
        if !owned
            .automatic(user_id, &resolved)
            .is_some_and(|given| given.id == workstation_id)
        {
            return Ok(Some(sibling.as_str().to_owned()));
        }
    }

    Ok(None)
}

/// Who started a Launch's job, read from its row: the queue's copy does not carry it.
pub enum StartedBy {
    Person,
    /// A Workstation's MCP access, whose Workstation (its id) is there with launching switched on.
    Workstation(u64),
    /// A Workstation's MCP access, whose Workstation was removed or switched launching off.
    Stopped,
}

impl StartedBy {
    pub async fn of(job: &Job) -> laravel::Result<Self> {
        let Some(job) = Job::find(job.id).await? else {
            return Ok(Self::Stopped);
        };
        if !job.via_workstation {
            return Ok(Self::Person);
        }
        let workstation = match job.workstation_id {
            Some(id) => Workstation::find(id).await?,
            None => None,
        };

        Ok(match workstation {
            Some(workstation) if workstation.mcp_launch => Self::Workstation(workstation.id),
            _ => Self::Stopped,
        })
    }
}

pub fn sibling_refused(sibling: &str, repository: &Repository) -> laravel::Error {
    laravel::abort_with(
        403,
        format!(
            "kitchen-setup.toml of {repository} names the sibling repository {sibling}, which the person's rules give to another Workstation or to Don't link, so this Workstation's MCP access does not launch it."
        ),
    )
}

fn elsewhere(repository: &Repository) -> laravel::Error {
    laravel::abort_with(
        403,
        format!(
            "This Workstation's MCP access does not launch for {repository}: the person's rules, or a Box the person has for the target, give it to another Workstation or to Don't link."
        ),
    )
}

/// A pause between a launch's count and its claim, so a test can try to write beside a launch
/// that has counted. It exists only with the `testing` feature, which `tests/` turn on.
#[cfg(feature = "testing")]
pub mod pause {
    use std::sync::atomic::{AtomicBool, Ordering};

    use tokio::sync::Notify;

    static ARMED: AtomicBool = AtomicBool::new(false);
    static COUNTED: Notify = Notify::const_new();
    static GO_ON: Notify = Notify::const_new();

    /// The next launch that counts waits there until [`go_on`].
    pub fn arm() {
        ARMED.store(true, Ordering::SeqCst);
    }

    /// Waits until an armed launch has counted.
    pub async fn until_counted() {
        COUNTED.notified().await;
    }

    pub fn go_on() {
        GO_ON.notify_one();
    }

    pub(super) async fn counted() {
        if ARMED.swap(false, Ordering::SeqCst) {
            COUNTED.notify_one();
            GO_ON.notified().await;
        }
    }
}
