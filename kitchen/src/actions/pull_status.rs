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

use crate::actions::github::pulls::{self, CheckAnswer, CheckRun, PullAnswer, ReviewAnswer};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, Issue, IssueState, Repository, RepositoryAccess};
use crate::actions::launch::TargetKind;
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
/// When this Kitchen first booted with statuses kept per Launch (#554): set once, at boot, by
/// [`mark_keyed`]. A status under the key of before is read only for a Box launched before then.
const KEYED_SINCE: &str = "box-status:keyed-since";
/// How long the lock of one ask is held at most: longer than its deadline, so it never ends
/// while its ask still runs.
const REFRESH_LEASE_SECONDS: i64 = 120;
/// How long after a failed ask the next one waits, so a GitHub that fails is not asked on every
/// status.
const RETRY_SECONDS: i64 = 30;
/// How long a person's Boxes of one repository share one list of its newest pull requests.
const RECENT_SECONDS: i64 = 40;
/// A status names this many pull requests at most: each open one costs four requests to GitHub.
pub const PULLS: usize = 10;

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
    /// When GitHub gave the oldest answer this holds: its checks and review may be a pass read
    /// earlier and reused (`checks_and_review`). The Warnings order the reads of one pull request
    /// by it. `None` in a status kept before #554.
    #[serde(default)]
    pub read_at: Option<Timestamp>,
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
    /// When GitHub was asked for this answer: the start of its read. `None` when it never did.
    pub checked_at: Option<Timestamp>,
    /// When GitHub gave the oldest answer this status holds, a pass read earlier and reused among
    /// them: never after `checked_at`. A status replaces a kept one only when it was read after
    /// it, by this first and `checked_at` next ([`keep`]). `None` in a status kept before #554,
    /// which then counts from `checked_at`.
    #[serde(default)]
    pub read_since: Option<Timestamp>,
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
/// a newer allow, from an ask behind with the launcher's token, lifts it. A status that leaves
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
    let last = kept(record).await?;
    if !denied
        && let Some(last) = &last
        && last
            .checked_at
            .is_some_and(|at| now().duration_since(at).as_secs() < FRESH_SECONDS)
    {
        return Ok(last.clone());
    }
    let failed_at: Option<Timestamp> = store.get(&failed_key(&key)).await.unwrap_or(None);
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
        refresh_behind(token, viewer.user.clone(), record.clone(), key)?;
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
fn refresh_behind(token: Option<Token>, person: User, record: BoxRecord, key: String) -> laravel::Result<()> {
    task::background(async move {
        let store = cache::store(STORE)?;
        let lock = store.lock(&format!("{key}:refreshing"), REFRESH_LEASE_SECONDS.seconds());
        lock.get(|| async {
            let asked = task::timeout(REFRESH_DEADLINE_SECONDS.seconds(), async {
                let token = match token {
                    Some(token) => token,
                    None => GitHubSource::Mcp.token(&person).await?,
                };
                let repository = &record.target()?.repository;
                let asked_at = now();
                let access = github::repository_access(&token, repository).await?;
                // A newer answer stored meanwhile, a refusal among them, stands.
                let stored = visibility::store(person.id, repository, access, asked_at).await?;
                if access < RepositoryAccess::Read || stored.refuses() {
                    return Ok(());
                }
                let mut behind = Behind {
                    token: &token,
                    person: person.id,
                };
                let (status, learned) = asked(&mut behind, &record).await?;
                if lock.refresh().await? {
                    keep(&record, &status).await?;
                    store.forget(&failed_key(&key)).await?;
                }
                record_learned(&record, &learned).await;
                Ok(())
            });
            if let Err(error) = asked.await.and_then(|asked| asked) {
                tracing::info!(machine = %record.machine, %error, "a Box's pull request status is stale");
                if lock.is_owned().await? {
                    store.put(&failed_key(&key), now(), 7.days()).await?;
                }
            }
            Ok(())
        })
        .await?;
        Ok(())
    })
}

pub fn failed_key(key: &str) -> String {
    format!("{key}:failed")
}

/// The last status GitHub gave for the Box, from the cache alone: GitHub is not asked.
pub async fn cached(record: &BoxRecord) -> laravel::Result<Option<BoxStatus>> {
    kept(record).await
}

/// The status kept under [`key`], else one kept under the key of before #554, which named no
/// Launch, for a Box launched before this Kitchen first booted with the new key
/// ([`KEYED_SINCE`]): what a card and the Warnings of before #554 showed for it, they show at the
/// deploy, and no more. Only a Kitchen of before #554 wrote the old key, and it stopped before
/// this one first booted, so a Box launched since has no status of its own there: one kept there
/// is an earlier Launch's, and no status. A status of another shape is no status. The fallback
/// can go a week after #554's deploy, when every status under the old key has expired.
async fn kept(record: &BoxRecord) -> laravel::Result<Option<BoxStatus>> {
    let store = cache::store(STORE)?;
    if let Some(status) = store.get::<BoxStatus>(&key(record)?).await.unwrap_or(None) {
        return Ok(Some(status));
    }
    let keyed_since: Option<Timestamp> = store.get(KEYED_SINCE).await.unwrap_or(None);
    if keyed_since.is_none_or(|since| record.launched_at >= since) {
        return Ok(None);
    }
    let legacy = format!("box-status:{}:{}", record.machine, record.target()?);

    Ok(store.get(&legacy).await.unwrap_or(None))
}

/// Notes when this Kitchen first booted with statuses kept per Launch ([`KEYED_SINCE`]), unless
/// an earlier boot did. Kept 8 days, longer than any status under the old key lives (7), so once
/// it expires and a later boot notes a later time, no such status is left.
pub async fn mark_keyed() -> laravel::Result<()> {
    cache::store(STORE)?.add(KEYED_SINCE, now(), 8.days()).await?;

    Ok(())
}

/// Keeps `status` as the Box's, unless the status kept is as new: read since, by its oldest
/// answer first ([`BoxStatus::read_since`]) and the start of its read next. Every writer, the
/// card's ask and the `pull-refresh` tick, keeps a status this way while it holds the Box's lock,
/// so an older read never replaces a newer one, whichever ends last. Whether it was kept.
pub(crate) async fn keep(record: &BoxRecord, status: &BoxStatus) -> laravel::Result<bool> {
    if kept(record)
        .await?
        .is_some_and(|kept| read_order(&kept) >= read_order(status))
    {
        return Ok(false);
    }
    cache::store(STORE)?.put(&key(record)?, status, 7.days()).await?;

    Ok(true)
}

fn read_order(status: &BoxStatus) -> (Option<Timestamp>, Option<Timestamp>) {
    (status.read_since.or(status.checked_at), status.checked_at)
}

/// One status per Launch of the Box: a relaunch starts from none, and a status asked for the Launch
/// before it is never kept for this one (#554).
pub fn key(record: &BoxRecord) -> laravel::Result<String> {
    Ok(format!(
        "box-status:{}:{}:{}",
        record.machine,
        record.launched_at.as_millisecond(),
        record.target()?
    ))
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
        read_since: None,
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

/// How a status asks GitHub, one request each: the card's ask behind its answer ([`Behind`]), or
/// the `pull-refresh` tick's, which reserves each request from a launcher's budget before it is
/// sent and asks each question once a pass (#554). Both read the same status the same way
/// ([`asked`]).
pub(crate) trait Asks {
    async fn pull(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<PullAnswer>>;
    async fn pulls_from_branch(&mut self, repository: &Repository, branch: &str) -> laravel::Result<Vec<PullAnswer>>;
    /// The repository's newest pull requests, and when GitHub gave them.
    async fn recent_pulls(&mut self, repository: &Repository) -> laravel::Result<(Vec<PullAnswer>, Timestamp)>;
    async fn issue(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<Issue>>;
    async fn statuses(&mut self, repository: &Repository, sha: &str) -> laravel::Result<Vec<String>>;
    async fn check_runs(&mut self, repository: &Repository, sha: &str) -> laravel::Result<Vec<CheckRun>>;
    async fn reviews(&mut self, repository: &Repository, number: u64) -> laravel::Result<Vec<ReviewAnswer>>;
}

/// The card's ask behind its answer, with the viewer's token, as before #554.
struct Behind<'a> {
    token: &'a Token,
    person: u64,
}

impl Asks for Behind<'_> {
    async fn pull(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<PullAnswer>> {
        pulls::pull(self.token, repository, number).await
    }

    async fn pulls_from_branch(&mut self, repository: &Repository, branch: &str) -> laravel::Result<Vec<PullAnswer>> {
        pulls::pulls_from_branch(self.token, repository, branch).await
    }

    async fn recent_pulls(&mut self, repository: &Repository) -> laravel::Result<(Vec<PullAnswer>, Timestamp)> {
        recent_pulls(self.token, self.person, repository).await
    }

    async fn issue(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<Issue>> {
        github::issue(self.token, repository, number).await
    }

    async fn statuses(&mut self, repository: &Repository, sha: &str) -> laravel::Result<Vec<String>> {
        pulls::statuses(self.token, repository, sha).await
    }

    async fn check_runs(&mut self, repository: &Repository, sha: &str) -> laravel::Result<Vec<CheckRun>> {
        pulls::check_runs(self.token, repository, sha).await
    }

    async fn reviews(&mut self, repository: &Repository, number: u64) -> laravel::Result<Vec<ReviewAnswer>> {
        pulls::reviews(self.token, repository, number).await
    }
}

/// Keeps what a status learned of the task's pull requests for the statistics.
pub(crate) async fn record_learned(record: &BoxRecord, learned: &[Learned]) {
    let Ok(target) = record.target() else {
        return;
    };
    for learned in learned {
        // The Box list is worth more than the statistics.
        if let Err(error) = task_outcomes::record(&target.repository, learned).await {
            tracing::warn!(repository = %target.repository, number = learned.number, %error, "a pull request's outcome was not kept");
        }
    }
}

/// The Box's status as GitHub answers `asks` now, and what it learned of the task's pull
/// requests: its pull requests listed ([`listed`]), then each one's details ([`Listing::read`]).
pub(crate) async fn asked(asks: &mut impl Asks, record: &BoxRecord) -> laravel::Result<(BoxStatus, Vec<Learned>)> {
    listed(asks, record).await?.read(asks).await
}

/// The requests [`listed`] sends for the Box: its pull requests and, for an issue, the
/// repository's newest and the issue, or for another Box of a pull request its own branch's.
pub(crate) fn list_requests(record: &BoxRecord) -> laravel::Result<u32> {
    Ok(match record.target()?.kind {
        TargetKind::Issue(_) => 3,
        TargetKind::PullRequest(_) if record.instance.is_some() => 2,
        _ => 1,
    })
}

/// The pull requests a Box's status names, listed, with what each one's details will ask.
pub(crate) struct Listing {
    record: BoxRecord,
    /// When the read started: every answer GitHub gives it is newer.
    started: Timestamp,
    /// When GitHub gave the lists, a person's newest pull requests shared for 40 seconds among them.
    listed_at: Timestamp,
    main: Option<u64>,
    issue: Option<Issue>,
    entries: Vec<Entry>,
}

struct Entry {
    answer: PullAnswer,
    /// The pull request's details are read: it is the Box's own or open.
    detailed: bool,
    /// Its own answer is asked: a list leaves out `mergeable`. Not a pull request Box's own
    /// pull request, which it was asked for by itself.
    asks_pull: bool,
    /// Its checks and review, kept and reused ([`known_checks`]), as they stood when listed.
    known: Option<Known>,
}

/// A pull request's checks and review as a read gave them, and when (`pull-checks:`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Known {
    checks: Checks,
    review: Review,
    at: Timestamp,
}

/// The Box's pull requests, as GitHub lists them now, ten at most and its own always. Nothing is
/// written.
pub(crate) async fn listed(asks: &mut impl Asks, record: &BoxRecord) -> laravel::Result<Listing> {
    let started = now();
    let target = record.target()?;
    let repository = &target.repository;
    let own = match target.kind {
        TargetKind::PullRequest(number) => asks.pull(repository, number).await?.into_iter().collect(),
        _ => asks.pulls_from_branch(repository, &record.branch).await?,
    };
    let main = own.first().map(|answer| answer.number);
    let mut listed_at = started;
    let (answers, issue) = match target.kind {
        TargetKind::Issue(number) => {
            let (recent, at) = asks.recent_pulls(repository).await?;
            listed_at = listed_at.min(at);
            let follow_ups = recent
                .into_iter()
                .filter(|answer| follows_up(answer, repository, &record.branch));
            (
                newest_first(own.into_iter().chain(follow_ups)),
                asks.issue(repository, number).await?,
            )
        }
        // Another Box of a pull request (#547) works on a branch of its own, and its pull requests
        // from there are its own too, after the one it is for.
        TargetKind::PullRequest(_) if record.instance.is_some() => {
            let from_branch = asks.pulls_from_branch(repository, &record.branch).await?;
            (
                own.into_iter().chain(newest_first(from_branch.into_iter())).collect(),
                None,
            )
        }
        _ => (own, None),
    };
    let main = main.or_else(|| answers.first().map(|answer| answer.number));

    let mut entries = Vec::new();
    for (index, answer) in answers.into_iter().enumerate() {
        let is_main = main == Some(answer.number);
        if index >= PULLS && !is_main {
            continue;
        }
        let detailed = is_main || answer.state == "open";
        let asks_pull = !matches!(target.kind, TargetKind::PullRequest(number) if answer.number == number);
        let known = match detailed {
            true => known_checks(repository, &answer).await?,
            false => None,
        };
        entries.push(Entry {
            answer,
            detailed,
            asks_pull,
            known,
        });
    }

    Ok(Listing {
        record: record.clone(),
        started,
        listed_at,
        main,
        issue,
        entries,
    })
}

impl Listing {
    /// The requests [`Listing::read`] sends: for each pull request whose details it reads, its own
    /// answer unless it was asked for by itself, and its commit statuses, check runs and reviews
    /// unless a pass is kept for them. Exact, unless a pull request changes between its listing
    /// and its own answer, which asks its checks again.
    pub(crate) fn requests(&self) -> u32 {
        self.entries
            .iter()
            .filter(|entry| entry.detailed)
            .map(|entry| u32::from(entry.asks_pull) + if entry.known.is_some() { 0 } else { 3 })
            .sum()
    }

    /// Every pull request listed, the details of each one read, or the read fails: a status is one
    /// whole read. Nothing is written but the checks and review it read ([`checks_and_review`]).
    pub(crate) async fn read(self, asks: &mut impl Asks) -> laravel::Result<(BoxStatus, Vec<Learned>)> {
        let Self {
            record,
            started,
            listed_at,
            main,
            issue,
            entries,
        } = self;
        let target = record.target()?;
        let repository = &target.repository;
        let mut statuses = Vec::new();
        let mut learned = Vec::new();
        for entry in entries {
            let Entry {
                answer,
                detailed,
                asks_pull,
                known,
            } = entry;
            if !detailed {
                learned.push(Learned::of(repository, &answer, None));
                statuses.push(status_of(answer, Checks::None, Review::Required, listed_at));
                continue;
            }
            let listed_key = checks_key(repository, &answer);
            let answer = match asks_pull {
                true => asks.pull(repository, answer.number).await?.unwrap_or(answer),
                false => answer,
            };
            // A pull request that changed since its listing has its checks asked again.
            let known = known.filter(|_| checks_key(repository, &answer) == listed_key);
            let known = checks_and_review(asks, repository, &answer, known).await?;
            learned.push(Learned::of(repository, &answer, Some(known.checks)));
            statuses.push(status_of(answer, known.checks, known.review, known.at.min(started)));
        }
        let pull = statuses.iter().find(|status| main == Some(status.number)).cloned();
        let read_since = statuses
            .iter()
            .filter_map(|status| status.read_at)
            .fold(listed_at, Timestamp::min);

        let (issue_state, title) = match (&target.kind, issue) {
            (TargetKind::Issue(_), Some(issue)) => (Some(issue.state), Some(issue.title)),
            (TargetKind::PullRequest(_), _) if pull.is_some() => (None, pull.as_ref().map(|pull| pull.title.clone())),
            _ => (stale(None, &record).issue_state, record.title.clone()),
        };

        Ok((
            BoxStatus {
                pull,
                pulls: statuses,
                issue_state,
                title,
                stale: false,
                checked_at: Some(started),
                read_since: Some(read_since),
                refreshing: false,
                github_hidden: false,
                github_refused: false,
            },
            learned,
        ))
    }
}

/// The repository's newest pull requests, asked once for all of a person's Boxes of it, and when
/// GitHub gave them.
async fn recent_pulls(
    token: &Token,
    person: u64,
    repository: &Repository,
) -> laravel::Result<(Vec<PullAnswer>, Timestamp)> {
    let store = cache::store(STORE)?;
    let key = format!("recent-pulls:{person}:{}", repository.to_string().to_ascii_lowercase());
    // A list kept before #554, without its time, is asked again.
    if let Some(known) = store.get(&key).await.unwrap_or(None) {
        return Ok(known);
    }
    let at = now();
    let recent = (pulls::recent_pulls(token, repository).await?, at);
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

fn checks_key(repository: &Repository, answer: &PullAnswer) -> String {
    format!(
        "pull-checks:{}#{}:{}:{}",
        repository.to_string().to_ascii_lowercase(),
        answer.number,
        answer.head.sha,
        answer.updated_at
    )
}

/// The pull request's checks and review as a read kept them, when they may be reused: they
/// passed, or none ran. Kept ten minutes. A pull request that changed has another key, and a
/// check that is run again does not change it. A failure is what a person runs again: reused, it
/// would hide the rerun's pass for ten minutes (#551), so it and a pending one are asked again. A
/// value kept before #554, without its time, is asked again.
async fn known_checks(repository: &Repository, answer: &PullAnswer) -> laravel::Result<Option<Known>> {
    let known: Option<Known> = cache::store(STORE)?
        .get(&checks_key(repository, answer))
        .await
        .unwrap_or(None);

    Ok(known.filter(|known| !matches!(known.checks, Checks::Pending | Checks::Failing)))
}

/// One pull request's checks and review: `known` when its listing found them kept for this very
/// commit and update ([`known_checks`]), else asked of GitHub and kept. The card and the
/// `pull-refresh` tick both read through this cache (#554), and a reused pass keeps the time
/// GitHub gave it, so the status that holds it counts as read then ([`keep`]).
async fn checks_and_review(
    asks: &mut impl Asks,
    repository: &Repository,
    answer: &PullAnswer,
    known: Option<Known>,
) -> laravel::Result<Known> {
    if let Some(known) = known {
        return Ok(known);
    }
    let key = checks_key(repository, answer);
    let at = now();
    let statuses = asks.statuses(repository, &answer.head.sha).await?;
    let runs = asks.check_runs(repository, &answer.head.sha).await?;
    let checks = checks_of(&CheckAnswer { statuses, runs });
    let review = review_of(&asks.reviews(repository, answer.number).await?);
    let known = Known { checks, review, at };
    cache::store(STORE)?.put(&key, known, 10.minutes()).await?;

    Ok(known)
}

fn status_of(answer: PullAnswer, checks: Checks, review: Review, read_at: Timestamp) -> PullStatus {
    PullStatus {
        read_at: Some(read_at),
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
