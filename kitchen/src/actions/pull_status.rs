//! Where a Box's pull request stands on GitHub (#419): its state, checks, review and whether it
//! merges, for the Box list, which loads it after the page rendered and again while it is open.
//! A pull request Box's is its own; an issue's or a repository's Box's are those opened from the
//! Box's branch, and an issue's also those from a follow-up branch, `issues/7-second-part` beside
//! `issues/7`. Another Box (#547) works on `box/<machine>`, which follows up no other Box's
//! branch, so each Box shows the pull requests of its own branch. GitHub failing never fails the answer: the last one known comes back,
//! marked stale. No answer waits for GitHub: one older than 20 seconds comes back at once, marked
//! `refreshing`, while GitHub is asked behind it (#567).

use std::collections::BTreeMap;

use laravel::auth::social::Token;
use laravel::cache;
use laravel::prelude::*;
use laravel::task;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::actions::github::pulls::{self, CheckAnswer, PullAnswer, ReviewAnswer};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, IssueState, Repository, RepositoryAccess};
use crate::actions::launch::TargetKind;
use crate::actions::pull_refresh;
use crate::actions::task_outcomes::{self, Learned};
use crate::actions::visibility::{self, Viewer};
use crate::models::{BoxRecord, TargetState, User};

/// The server and the queue worker share it, as they share the database.
const STORE: &str = "database";
/// An answer younger than this is given again without asking GitHub, so that tabs open on one
/// list do not each ask.
const FRESH_SECONDS: i64 = 20;
/// How long one ask behind a status may take, a grant's renewal included.
const REFRESH_DEADLINE_SECONDS: i64 = 60;
/// How long the lock of one ask is held at most: longer than its deadline, so it never ends
/// while its ask still runs.
const REFRESH_LEASE_SECONDS: i64 = 120;
/// How long after a failed ask the next one waits, so a GitHub that fails is not asked on every
/// status.
const RETRY_SECONDS: i64 = 30;
/// How long a person's Boxes of one repository share one list of its newest pull requests.
const RECENT_SECONDS: i64 = 40;
/// How old the launcher's own allow may be for their card to show a fresh status without asking
/// (ADR-0007): an ask stores the allow before it reads the pull requests, up to its deadline, and
/// its status is fresh for [`FRESH_SECONDS`] after, so their own asks always qualify, and another
/// viewer's fresh status is not shown on an allow older than this.
const OWN_ALLOW_SECONDS: i64 = FRESH_SECONDS + REFRESH_DEADLINE_SECONDS;
/// A status names this many pull requests at most: each open one costs four requests to GitHub.
const PULLS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum PullState {
    Draft,
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Checks {
    Passing,
    Failing,
    Pending,
    /// No check ran, or the token may not read them.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Approved,
    ChangesRequested,
    Required,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mergeable {
    Clean,
    Conflicts,
    /// GitHub has not computed it yet, or the pull request is closed.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullStatus {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PullState,
    pub checks: Checks,
    pub review: Review,
    pub mergeable: Mergeable,
    pub head_sha: String,
    pub updated_at: String,
}

/// What the Box list shows of a Box's issue and pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxStatus {
    /// The newest pull request from the Box's own branch, else the newest of `pulls`.
    pub pull: Option<PullStatus>,
    /// Every pull request made for the Box's target, newest first. One that is merged or closed
    /// has its checks and review only when it is `pull`.
    pub pulls: Vec<PullStatus>,
    /// The label beside the target: an issue's state, a pull request Box's when its pull request
    /// is not shown, `None` for a repository's Box.
    pub issue_state: Option<IssueState>,
    pub title: Option<String>,
    /// GitHub did not answer the last ask, so this is the last answer known, or what the
    /// Kitchen stored.
    pub stale: bool,
    /// When GitHub gave this answer. `None` when it never did.
    pub checked_at: Option<Timestamp>,
    /// GitHub is being asked behind this answer, which is older than 20 seconds or, without
    /// `checked_at`, what the Kitchen stored. Asked again soon, the status has GitHub's answer.
    /// Within 30 seconds of a failed ask GitHub is not asked again, and this is `false`.
    #[serde(default)]
    pub refreshing: bool,
    /// GitHub's fields are withheld from this viewer: their stored answer is a refusal, or the
    /// launcher's status is older than 20 seconds. The card then shows what this status holds and nothing of
    /// its row's. Always `false` in a stored status.
    #[serde(default)]
    pub github_hidden: bool,
    /// GitHub's fields are withheld because GitHub refused this viewer the repository, not
    /// because an ask has not answered yet. Always `false` in a stored status.
    #[serde(default)]
    pub github_refused: bool,
}

/// The Box's status for a person who sees the Box, at once: the last answer GitHub gave, and
/// while it is older than 20 seconds GitHub is asked behind it with the person's token
/// (`refreshing`). When the last ask behind it failed, without any token of theirs too, the last
/// answer known, marked stale.
///
/// `find_box` admits a launcher without GitHub, so a launcher whose access to the repository is
/// gone would see the cached answer. Theirs is shown only while it is younger than 20 seconds;
/// otherwise the status leaves GitHub's fields out until the ask behind it, which asks the
/// repository first, answers, also when GitHub fails. A launcher never sees more than before #567,
/// when an older status waited for their own ask. After a refusal the repository is asked again
/// 30 seconds later. While the launcher's newest answer ([`visibility::stored`]) is a refusal, of
/// any age, no status is shown however fresh, since another viewer may have just asked for it, and
/// neither the title nor the issue state the Kitchen recorded, which a webhook keeps current. Only
/// a newer allow, from an ask behind with the launcher's token, lifts it. A fresh status is shown to
/// the launcher without asking only while their newest answer is an allow younger than
/// [`OWN_ALLOW_SECONDS`] (ADR-0007): another viewer's ask may have written it after the launcher
/// lost the repository, and nothing stored is no allow. Behind such a status the card asks only
/// the repository's access ([`Asks::Access`]), which writes nothing another viewer reads. A status that leaves
/// GitHub's fields out says so (`github_hidden`), and one that leaves them out for a refusal says
/// that too (`github_refused`).
pub async fn of(viewer: &mut Viewer<'_>, record: &BoxRecord) -> laravel::Result<BoxStatus> {
    let store = cache::store(STORE)?;
    let key = key(record)?;
    let answer = match record.user_id == viewer.user.id {
        true => visibility::stored(viewer.user.id, &record.target()?.repository).await?,
        false => None,
    };
    let denied = answer.is_some_and(|answer| answer.refuses());
    // An answer of another shape, from before a deploy, is no answer...
    let last: Option<BoxStatus> = store.get(&key).await.unwrap_or(None);
    let fresh = younger_than(last.as_ref(), FRESH_SECONDS);
    if fresh && (record.user_id != viewer.user.id || allows_fresh(answer)) {
        return Ok(last.expect("a fresh status"));
    }
    // Only the launcher gets here with a fresh status, which lacks only their own allow: their
    // card asks for that alone, and writes nothing another viewer reads (ADR-0007).
    let asks = if fresh { Asks::Access } else { Asks::Status };
    let failed_at = failed_at(&key, record.user_id == viewer.user.id, asks).await?;
    // An older answer is never shown to the launcher, failed or not: only their own ask, which is
    // behind it, may say they still read the repository.
    let shown = record.user_id != viewer.user.id;
    let denied_lately =
        denied && answer.is_some_and(|answer| now().duration_since(answer.at).as_secs() < RETRY_SECONDS);
    let shown_last = if shown { last.clone() } else { None };

    // The session's token is at hand. Without it the MCP tools' token is used, which may renew a
    // grant at GitHub, so it is found behind the answer, never before it.
    let token = match viewer.token().await {
        Ok(token) => Some(token.clone()),
        Err(error) if error.is::<GitHubTokenNeeded>() => None,
        Err(error) => {
            tracing::info!(machine = %record.machine, %error, "a Box's pull request status is stale");
            // Their own token failed now, which shows the last answer, as it did before.
            let shown = !denied;
            let last = if shown { last } else { None };
            return Ok(hidden_if(denied, !shown, stale(last, record)));
        }
    };
    let refreshing = !denied_lately && failed_at.is_none_or(|at| now().duration_since(at).as_secs() >= RETRY_SECONDS);
    if refreshing {
        refresh_behind(token, viewer.user.clone(), record.clone(), key, asks)?;
    }
    Ok(hidden_if(
        denied,
        !shown,
        BoxStatus {
            stale: failed_at.is_some(),
            refreshing,
            ..shown_last.unwrap_or_else(|| stale(None, record))
        },
    ))
}

/// Whether the launcher's card would ask behind the Box's status now (#554): [`of`]'s conditions,
/// read for the launcher. Their newest answer is not a refusal younger than [`RETRY_SECONDS`],
/// the last status is not younger than [`FRESH_SECONDS`] while their allow younger than
/// [`OWN_ALLOW_SECONDS`] shows it, and no
/// card's ask failed within [`RETRY_SECONDS`]. The `pull-refresh` tick picks only such a Box. It
/// reads them on its own so that [`of`], which a card waits for, stays as it is.
pub async fn card_would_ask(record: &BoxRecord) -> laravel::Result<bool> {
    let store = cache::store(STORE)?;
    let key = key(record)?;
    let answer = visibility::stored(record.user_id, &record.target()?.repository).await?;
    let denied = answer.is_some_and(|answer| answer.refuses());
    if denied && answer.is_some_and(|answer| now().duration_since(answer.at).as_secs() < RETRY_SECONDS) {
        return Ok(false);
    }
    let last: Option<BoxStatus> = store.get(&key).await.unwrap_or(None);
    let fresh = younger_than(last.as_ref(), FRESH_SECONDS);
    if fresh && allows_fresh(answer) {
        return Ok(false);
    }
    let asks = if fresh { Asks::Access } else { Asks::Status };
    let failed_at = failed_at(&key, true, asks).await?;

    Ok(failed_at.is_none_or(|at| now().duration_since(at).as_secs() >= RETRY_SECONDS))
}

/// When an ask failed last that holds back this viewer's next ask of `asks`. The launcher's own
/// failures, before any status was read (no token, a token GitHub turned down), hold back only the
/// launcher, and every ask of theirs. A failure in reading the status holds back every viewer's
/// next status ask (ADR-0007).
async fn failed_at(key: &str, launcher: bool, asks: Asks) -> laravel::Result<Option<Timestamp>> {
    let store = cache::store(STORE)?;
    let own: Option<Timestamp> = match launcher {
        true => store.get(&failed_key(key, Asks::Access)).await.unwrap_or(None),
        false => None,
    };
    let shared: Option<Timestamp> = match asks {
        Asks::Status => store.get(&failed_key(key, Asks::Status)).await.unwrap_or(None),
        Asks::Access => None,
    };

    Ok(own.max(shared))
}

/// Whether the status was checked less than `seconds` ago.
fn younger_than(status: Option<&BoxStatus>, seconds: i64) -> bool {
    status
        .and_then(|status| status.checked_at)
        .is_some_and(|at| now().duration_since(at).as_secs() < seconds)
}

/// Whether the launcher's newest answer is an allow younger than [`OWN_ALLOW_SECONDS`]: only then
/// does their card show a fresh status without asking, since another viewer may have written it
/// after the launcher lost the repository (ADR-0007). A refusal or no answer is no.
fn allows_fresh(answer: Option<visibility::Stored>) -> bool {
    answer.is_some_and(|answer| !answer.refuses() && now().duration_since(answer.at).as_secs() < OWN_ALLOW_SECONDS)
}

/// When the launcher last read the Box's status with their own token (ADR-0007): its last check,
/// but no later than their newest allow of the repository, since another viewer's ask may have
/// written it since. No status, nothing stored or a refusal is never. The `pull-refresh` tick
/// asks again once this ages, so a teammate's open card, which keeps the status fresh, never
/// keeps the launcher's allow from being renewed.
pub async fn launcher_read_at(record: &BoxRecord) -> laravel::Result<Option<Timestamp>> {
    let allowed_at = visibility::stored(record.user_id, &record.target()?.repository)
        .await?
        .filter(|answer| !answer.refuses())
        .map(|answer| answer.at);
    let checked_at = cached(record).await?.and_then(|status| status.checked_at);

    Ok(checked_at.min(allowed_at))
}

/// The status as `withheld` leaves it, marked `github_hidden`, and without the title and issue
/// state the Kitchen recorded for a launcher GitHub refused the repository.
fn hidden_if(denied: bool, withheld: bool, status: BoxStatus) -> BoxStatus {
    let status = BoxStatus {
        github_hidden: withheld,
        github_refused: denied,
        ..status
    };
    match denied {
        true => BoxStatus {
            issue_state: None,
            title: None,
            ..status
        },
        false => status,
    }
}

/// Asks GitHub for the Box's status in the background and keeps the answer, with the session's
/// token or else the one the MCP tools ask with: the newest sign-in's, or the person's grant. A
/// session keeps its token for an hour at most and hands it to a launch, while the Dashboard
/// stays open. The repository is asked first and its answer stored, and a person GitHub no longer
/// lets read it gets no status kept. A failure, no token at all or no answer within
/// [`REFRESH_DEADLINE_SECONDS`] among them, is kept beside the answer with its time, and the
/// answer stays GitHub's own, as the Warnings read it. One ask per Box runs at a time, across the
/// Kitchen's processes, and what it learned is kept only within its deadline and while it still
/// holds the lock.
fn refresh_behind(
    token: Option<Token>,
    person: User,
    record: BoxRecord,
    key: String,
    asks: Asks,
) -> laravel::Result<()> {
    task::background(async move {
        refresh(token, person, record, key, Asker::Card, asks).await?;
        Ok(())
    })
}

/// Who asks behind a status.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asker {
    /// A card: its failure holds every card's next ask for [`RETRY_SECONDS`].
    Card,
    /// The `pull-refresh` tick: its failure is left to the tick's own backoff, so a card opened
    /// after it asks at once, as it did before the tick (#554).
    Tick,
}

/// What an ask behind a status asks GitHub.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asks {
    /// The repository, then the status every viewer of the Box reads.
    Status,
    /// The repository alone, for the launcher's allow beside a status another viewer's ask keeps
    /// fresh (ADR-0007). It writes only that answer: no status, no `checks`, and a failure of its
    /// own, which holds back only the launcher's next ask of their access.
    Access,
}

/// What the `pull-refresh` tick's ask of a Box came to.
#[derive(Debug)]
pub enum Asked {
    /// Nothing was asked: the launcher's card would not ask now (a fresh answer, a refusal or a
    /// card's failure within [`RETRY_SECONDS`]), or another ask of the Box holds its lock.
    Skipped,
    /// The ask ended without a failure: a status or a refusal was kept.
    Answered,
    /// Only the launcher's access was asked, beside a fresh status, and the answer kept. The
    /// status was not asked, so the tick does not count it as tried (ADR-0007).
    Renewed,
    Failed(laravel::Error),
}

/// The ask behind a card, awaited (#554): the `pull-refresh` tick asks with the launcher's own
/// token exactly as a card of theirs would at this moment. It passes the card's gates for the
/// launcher, and asks under the same lock, deadline and keys. Nothing is asked where their card
/// would not ask, nor while another ask of the Box holds its lock. A failure is not noted for the
/// cards: the tick gets the ask's own error, which it logged, and backs off on its own. The token
/// is the launcher's own as it is once the lock is held ([`github::own_token_now`]), as a card
/// resolves its token under the lock: one that ran out while the lock was awaited is never sent.
/// Beside a status younger than the tick's [`pull_refresh::STALE_SECONDS`] it asks only the
/// launcher's access ([`Asks::Access`]).
pub async fn refresh_now(person: User, record: BoxRecord) -> laravel::Result<Asked> {
    if !card_would_ask(&record).await? {
        return Ok(Asked::Skipped);
    }
    let key = key(&record)?;
    // A status no older than the tick would ask for needs only the launcher's allow, so a teammate's
    // card keeps what it read and the tick writes nothing of it (ADR-0007).
    let asks = match younger_than(cached(&record).await?.as_ref(), pull_refresh::STALE_SECONDS) {
        true => Asks::Access,
        false => Asks::Status,
    };

    Ok(match refresh(None, person, record, key, Asker::Tick, asks).await? {
        None => Asked::Skipped,
        Some(None) if asks == Asks::Access => Asked::Renewed,
        Some(None) => Asked::Answered,
        Some(Some(error)) => Asked::Failed(error),
    })
}

/// The ask behind a status under the Box's lock: `None` when another ask holds it, else the ask's
/// failure, if any.
async fn refresh(
    token: Option<Token>,
    person: User,
    record: BoxRecord,
    key: String,
    asker: Asker,
    asks: Asks,
) -> laravel::Result<Option<Option<laravel::Error>>> {
    let store = cache::store(STORE)?;
    let lock_key = match asks {
        Asks::Status => format!("{key}:refreshing"),
        Asks::Access => format!("{key}:access"),
    };
    let launcher = record.user_id == person.id;
    let lock = store.lock(&lock_key, REFRESH_LEASE_SECONDS.seconds());
    lock.get(|| async {
        // Set once the person's own token and access are settled: a failure before it is theirs.
        let reading = std::sync::atomic::AtomicBool::new(false);
        let asked = task::timeout(REFRESH_DEADLINE_SECONDS.seconds(), async {
            let asked_at = now();
            let token = match (token, asker) {
                (Some(token), _) => token,
                (None, Asker::Card) => GitHubSource::Mcp.token(&person).await?,
                (None, Asker::Tick) => github::own_token_now(&person).await?.ok_or(GitHubTokenNeeded)?,
            };
            let repository = &record.target()?.repository;
            let access = github::repository_access(&token, repository).await?;
            visibility::store(person.id, repository, access, asked_at).await?;
            if launcher {
                store.forget(&failed_key(&key, Asks::Access)).await?;
            }
            if asks == Asks::Access || access < RepositoryAccess::Read {
                return Ok(());
            }
            reading.store(true, std::sync::atomic::Ordering::SeqCst);
            let status = asked(&token, person.id, &record).await?;
            if lock.refresh().await? {
                store.put(&key, &status, 7.days()).await?;
                store.forget(&failed_key(&key, Asks::Status)).await?;
            }
            Ok(())
        });
        let Err(error) = asked.await.and_then(|asked| asked) else {
            return Ok(None);
        };
        tracing::info!(machine = %record.machine, %error, "a Box's pull request status is stale");
        // The launcher's own token or access failing is theirs alone: it never holds back
        // another viewer's card (ADR-0007).
        let own = launcher && (asks == Asks::Access || !reading.load(std::sync::atomic::Ordering::SeqCst));
        let marker = if own { Asks::Access } else { Asks::Status };
        if asker == Asker::Card && lock.is_owned().await? {
            store.put(&failed_key(&key, marker), now(), 7.days()).await?;
        }
        Ok(Some(error))
    })
    .await
}

fn failed_key(key: &str, asks: Asks) -> String {
    match asks {
        Asks::Status => format!("{key}:failed"),
        Asks::Access => format!("{key}:access-failed"),
    }
}

/// The last status GitHub gave for the Box, from the cache alone: GitHub is not asked.
pub async fn cached(record: &BoxRecord) -> laravel::Result<Option<BoxStatus>> {
    Ok(cache::store(STORE)?.get(&key(record)?).await.unwrap_or(None))
}

fn key(record: &BoxRecord) -> laravel::Result<String> {
    Ok(format!("box-status:{}:{}", record.machine, record.target()?))
}

fn stale(last: Option<BoxStatus>, record: &BoxRecord) -> BoxStatus {
    let status = last.unwrap_or_else(|| BoxStatus {
        pull: None,
        pulls: Vec::new(),
        issue_state: record.target_state.map(|state| match state {
            TargetState::Open => IssueState::Open,
            TargetState::Closed => IssueState::Closed,
            TargetState::Merged => IssueState::Merged,
        }),
        title: record.title.clone(),
        stale: true,
        checked_at: None,
        refreshing: false,
        github_hidden: false,
        github_refused: false,
    });

    BoxStatus {
        stale: true,
        refreshing: false,
        ..status
    }
}

async fn asked(token: &Token, person: u64, record: &BoxRecord) -> laravel::Result<BoxStatus> {
    let target = record.target()?;
    let repository = &target.repository;
    let own = match target.kind {
        TargetKind::PullRequest(number) => pulls::pull(token, repository, number).await?.into_iter().collect(),
        _ => pulls::pulls_from_branch(token, repository, &record.branch).await?,
    };
    let main = own.first().map(|answer| answer.number);
    let (answers, issue) = match target.kind {
        TargetKind::Issue(number) => {
            let recent = recent_pulls(token, person, repository).await?;
            let follow_ups = recent
                .into_iter()
                .filter(|answer| follows_up(answer, repository, &record.branch));
            (
                newest_first(own.into_iter().chain(follow_ups)),
                github::issue(token, repository, number).await?,
            )
        }
        // Another Box of a pull request (#547) works on a branch of its own, and its pull requests
        // from there are its own too, after the one it is for.
        TargetKind::PullRequest(_) if record.instance.is_some() => {
            let from_branch = pulls::pulls_from_branch(token, repository, &record.branch).await?;
            (
                own.into_iter().chain(newest_first(from_branch.into_iter())).collect(),
                None,
            )
        }
        _ => (own, None),
    };
    let main = main.or_else(|| answers.first().map(|answer| answer.number));

    let mut statuses = Vec::new();
    let mut learned = Vec::new();
    for (index, answer) in answers.into_iter().enumerate() {
        let is_main = main == Some(answer.number);
        if index >= PULLS && !is_main {
            continue;
        }
        statuses.push(if is_main || answer.state == "open" {
            // A list leaves out `mergeable`, so the pull request is asked for itself...
            let answer = match target.kind {
                TargetKind::PullRequest(number) if answer.number == number => answer,
                _ => pulls::pull(token, repository, answer.number).await?.unwrap_or(answer),
            };
            let (checks, review) = checks_and_review(token, repository, &answer).await?;
            learned.push(Learned::of(repository, &answer, Some(checks)));
            status_of(answer, checks, review)
        } else {
            learned.push(Learned::of(repository, &answer, None));
            status_of(answer, Checks::None, Review::Required)
        });
    }
    for learned in &learned {
        // The Box list is worth more than the statistics.
        if let Err(error) = task_outcomes::record(repository, learned).await {
            tracing::warn!(%repository, number = learned.number, %error, "a pull request's outcome was not kept");
        }
    }
    let pull = statuses.iter().find(|status| main == Some(status.number)).cloned();

    let (issue_state, title) = match (&target.kind, issue) {
        (TargetKind::Issue(_), Some(issue)) => (Some(issue.state), Some(issue.title)),
        (TargetKind::PullRequest(_), _) if pull.is_some() => (None, pull.as_ref().map(|pull| pull.title.clone())),
        _ => (stale(None, record).issue_state, record.title.clone()),
    };

    Ok(BoxStatus {
        pull,
        pulls: statuses,
        issue_state,
        title,
        stale: false,
        checked_at: Some(now()),
        refreshing: false,
        github_hidden: false,
        github_refused: false,
    })
}

/// The repository's newest pull requests, asked once for all of a person's Boxes of it.
async fn recent_pulls(token: &Token, person: u64, repository: &Repository) -> laravel::Result<Vec<PullAnswer>> {
    let store = cache::store(STORE)?;
    let key = format!("recent-pulls:{person}:{}", repository.to_string().to_ascii_lowercase());
    if let Some(known) = store.get(&key).await.unwrap_or(None) {
        return Ok(known);
    }
    let recent = pulls::recent_pulls(token, repository).await?;
    store.put(&key, &recent, RECENT_SECONDS.seconds()).await?;

    Ok(recent)
}

/// Whether the pull request comes from a follow-up of `branch` in the repository itself:
/// `issues/7-docs` follows up `issues/7`, `issues/71` does not.
fn follows_up(answer: &PullAnswer, repository: &Repository, branch: &str) -> bool {
    own_branch(answer, repository).is_some_and(|head| continues(head, branch))
}

/// The branch a pull request comes from, when it is one of the repository itself and no fork's.
pub fn own_branch<'a>(answer: &'a PullAnswer, repository: &Repository) -> Option<&'a str> {
    let (owner, head) = answer.head.label.as_deref()?.split_once(':')?;

    owner.eq_ignore_ascii_case(repository.owner()).then_some(head)
}

/// Whether `head` is `branch` followed by a dash.
pub fn continues(head: &str, branch: &str) -> bool {
    head.strip_prefix(branch).is_some_and(|rest| rest.starts_with('-'))
}

fn newest_first(answers: impl Iterator<Item = PullAnswer>) -> Vec<PullAnswer> {
    let by_number: BTreeMap<u64, PullAnswer> = answers.map(|answer| (answer.number, answer)).collect();

    by_number.into_values().rev().collect()
}

/// One pull request's checks and review, asked again when the pull request changed, its checks
/// were still running or failed, or ten minutes passed. A check that is run again does not change
/// the pull request, and a failure is what a person runs again: kept, it would hide the rerun's
/// pass for ten minutes (#551). A pass is kept, so a failure after it shows once they are over.
async fn checks_and_review(
    token: &Token,
    repository: &Repository,
    answer: &PullAnswer,
) -> laravel::Result<(Checks, Review)> {
    let store = cache::store(STORE)?;
    let key = format!(
        "pull-checks:{}#{}:{}:{}",
        repository.to_string().to_ascii_lowercase(),
        answer.number,
        answer.head.sha,
        answer.updated_at
    );
    let known: Option<(Checks, Review)> = store.get(&key).await.unwrap_or(None);
    Ok(match known {
        Some(known) if !matches!(known.0, Checks::Pending | Checks::Failing) => known,
        _ => {
            let checks = checks_of(&pulls::checks(token, repository, &answer.head.sha).await?);
            let review = review_of(&pulls::reviews(token, repository, answer.number).await?);
            store.put(&key, (checks, review), 10.minutes()).await?;
            (checks, review)
        }
    })
}

fn status_of(answer: PullAnswer, checks: Checks, review: Review) -> PullStatus {
    PullStatus {
        state: state_of(&answer),
        mergeable: mergeable_of(answer.mergeable, answer.mergeable_state.as_deref()),
        checks,
        review,
        number: answer.number,
        url: answer.html_url,
        title: answer.title,
        head_sha: answer.head.sha,
        updated_at: answer.updated_at,
    }
}

fn now() -> Timestamp {
    Timestamp::from(laravel::now())
}

pub fn state_of(answer: &PullAnswer) -> PullState {
    match (answer.state.as_str(), answer.merged_at.is_some(), answer.draft) {
        (_, true, _) => PullState::Merged,
        ("closed", _, _) => PullState::Closed,
        (_, _, true) => PullState::Draft,
        _ => PullState::Open,
    }
}

/// A failure anywhere fails the checks; otherwise one still running keeps them pending.
pub fn checks_of(answer: &CheckAnswer) -> Checks {
    let failed_status = answer
        .statuses
        .iter()
        .any(|state| matches!(state.as_str(), "failure" | "error"));
    let failed_run = answer.runs.iter().any(|run| {
        matches!(
            run.conclusion.as_deref(),
            Some("failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure")
        )
    });
    if failed_status || failed_run {
        return Checks::Failing;
    }
    let running = answer.statuses.iter().any(|state| state == "pending")
        || answer.runs.iter().any(|run| run.status != "completed");
    if running {
        return Checks::Pending;
    }
    let passed = answer.statuses.iter().any(|state| state == "success")
        || answer
            .runs
            .iter()
            .any(|run| run.conclusion.as_deref() == Some("success"));

    if passed { Checks::Passing } else { Checks::None }
}

/// Each reviewer's latest review that approves, asks for changes or was dismissed counts; a
/// comment does not change where a reviewer stands.
pub fn review_of(reviews: &[ReviewAnswer]) -> Review {
    let mut standing: Vec<(&str, &str)> = Vec::new();
    for review in reviews {
        if !matches!(review.state.as_str(), "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED") {
            continue;
        }
        standing.retain(|(reviewer, _)| *reviewer != review.reviewer);
        standing.push((&review.reviewer, &review.state));
    }

    if standing.iter().any(|(_, state)| *state == "CHANGES_REQUESTED") {
        Review::ChangesRequested
    } else if standing.iter().any(|(_, state)| *state == "APPROVED") {
        Review::Approved
    } else {
        Review::Required
    }
}

pub fn mergeable_of(mergeable: Option<bool>, mergeable_state: Option<&str>) -> Mergeable {
    match (mergeable, mergeable_state) {
        (Some(false), _) | (_, Some("dirty")) => Mergeable::Conflicts,
        (Some(true), _) => Mergeable::Clean,
        (None, _) => Mergeable::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::github::pulls::{CheckRun, Head};

    fn run(status: &str, conclusion: Option<&str>) -> CheckRun {
        CheckRun {
            status: status.to_owned(),
            conclusion: conclusion.map(str::to_owned),
        }
    }

    fn checks(statuses: &[&str], runs: Vec<CheckRun>) -> Checks {
        checks_of(&CheckAnswer {
            statuses: statuses.iter().map(|state| (*state).to_owned()).collect(),
            runs,
        })
    }

    #[test]
    fn a_failure_anywhere_fails_the_checks_and_a_running_one_keeps_them_pending() {
        assert_eq!(checks(&[], vec![]), Checks::None);
        assert_eq!(checks(&[], vec![run("completed", Some("skipped"))]), Checks::None);
        assert_eq!(checks(&["success"], vec![]), Checks::Passing);
        assert_eq!(
            checks(
                &[],
                vec![run("completed", Some("success")), run("completed", Some("neutral"))]
            ),
            Checks::Passing
        );
        assert_eq!(checks(&["success"], vec![run("in_progress", None)]), Checks::Pending);
        assert_eq!(checks(&["pending"], vec![]), Checks::Pending);
        assert_eq!(
            checks(&["pending"], vec![run("completed", Some("timed_out"))]),
            Checks::Failing
        );
        assert_eq!(checks(&["error"], vec![run("queued", None)]), Checks::Failing);
        assert_eq!(checks(&[], vec![run("completed", Some("cancelled"))]), Checks::Failing);
    }

    fn review(reviewer: &str, state: &str) -> ReviewAnswer {
        ReviewAnswer {
            reviewer: reviewer.to_owned(),
            state: state.to_owned(),
        }
    }

    #[test]
    fn each_reviewers_latest_verdict_counts_and_comments_change_nothing() {
        assert_eq!(review_of(&[]), Review::Required);
        assert_eq!(review_of(&[review("ann", "COMMENTED")]), Review::Required);
        assert_eq!(
            review_of(&[review("ann", "APPROVED"), review("ann", "COMMENTED")]),
            Review::Approved
        );
        assert_eq!(
            review_of(&[review("ann", "CHANGES_REQUESTED"), review("ann", "APPROVED")]),
            Review::Approved
        );
        assert_eq!(
            review_of(&[review("ann", "APPROVED"), review("bo", "CHANGES_REQUESTED")]),
            Review::ChangesRequested
        );
        assert_eq!(
            review_of(&[review("ann", "APPROVED"), review("ann", "DISMISSED")]),
            Review::Required
        );
    }

    fn answer(state: &str, merged: bool, draft: bool) -> PullAnswer {
        PullAnswer {
            number: 1,
            html_url: String::new(),
            title: String::new(),
            draft,
            state: state.to_owned(),
            merged_at: merged.then(|| "2026-12-01T00:00:00Z".to_owned()),
            mergeable: None,
            mergeable_state: None,
            head: Head {
                sha: String::new(),
                label: None,
            },
            updated_at: String::new(),
            additions: None,
            deletions: None,
        }
    }

    #[test]
    fn a_pull_request_is_merged_closed_a_draft_or_open() {
        assert_eq!(state_of(&answer("closed", true, false)), PullState::Merged);
        assert_eq!(state_of(&answer("closed", false, true)), PullState::Closed);
        assert_eq!(state_of(&answer("open", false, true)), PullState::Draft);
        assert_eq!(state_of(&answer("open", false, false)), PullState::Open);
    }

    #[test]
    fn a_follow_up_is_a_longer_branch_name_of_the_same_repository() {
        let repository: Repository = "moyn-dev/kitchen".parse().unwrap();
        let from = |label: &str| {
            let mut answer = answer("open", false, false);
            answer.head.label = Some(label.to_owned());
            follows_up(&answer, &repository, "issues/7")
        };
        assert!(from("moyn-dev:issues/7-docs"));
        assert!(!from("moyn-dev:issues/71"));
        assert!(!from("moyn-dev:issues/71-docs"));
        assert!(!from("somebody:issues/7-docs"));
        assert!(!from("moyn-dev:fix/issues/7-docs"));
    }

    #[test]
    fn a_pull_request_conflicts_when_github_says_it_cannot_merge_or_is_dirty() {
        assert_eq!(mergeable_of(Some(true), Some("clean")), Mergeable::Clean);
        assert_eq!(mergeable_of(Some(true), Some("blocked")), Mergeable::Clean);
        assert_eq!(mergeable_of(Some(false), Some("dirty")), Mergeable::Conflicts);
        assert_eq!(mergeable_of(None, Some("dirty")), Mergeable::Conflicts);
        assert_eq!(mergeable_of(None, Some("unknown")), Mergeable::Unknown);
        assert_eq!(mergeable_of(None, None), Mergeable::Unknown);
    }
}
