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
/// How long the lock of one ask is held at most: longer than its deadline, so it never ends
/// while its ask still runs.
const REFRESH_LEASE_SECONDS: i64 = 120;
/// How long after a failed ask the next one waits, so a GitHub that fails is not asked on every
/// status.
const RETRY_SECONDS: i64 = 30;
/// How long a person's Boxes of one repository share one list of its newest pull requests.
const RECENT_SECONDS: i64 = 40;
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
    /// What each source of the checks read, when the `pull-refresh` tick asked for them (#554).
    /// `None` in a status the card's ask behind it wrote, whose `checks` count a source GitHub
    /// refused as no check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<CheckSources>,
}

impl PullStatus {
    /// When GitHub read what this pull request's `checks` rest on, in a status checked at
    /// `checked_at` (#554). Each source is dated by its own read: a failure by the newest read of
    /// a failing source, since one failing source fails the checks, and anything else by the
    /// oldest read of the two. `None` says nothing of the checks, and no warning opens or closes
    /// on it: no failing source, and a source with no known read, which may fail.
    pub fn checks_read_at(&self, checked_at: Timestamp) -> Option<Timestamp> {
        let Some(sources) = &self.sources else {
            return Some(checked_at);
        };
        let read = || [sources.statuses, sources.runs].into_iter().flatten();
        if let Some(failed) = read()
            .filter(|read| read.checks == Checks::Failing)
            .map(|read| read.at)
            .max()
        {
            return Some(failed);
        }
        if sources.unreadable() {
            return None;
        }

        read().map(|read| read.at).min()
    }

    /// This pull request as a status the tick writes, each source of its checks dated: a status
    /// the card's ask wrote counts its `checks` as what each source read at its `checked_at`.
    /// A failure it saw then may have come from either source, so neither counts as passing.
    fn with_sources(self, checked_at: Option<Timestamp>) -> Self {
        if self.sources.is_some() {
            return self;
        }
        let read = checked_at.map(|at| SourceRead {
            checks: self.checks,
            at,
        });

        Self {
            sources: Some(CheckSources {
                statuses: read,
                runs: read,
            }),
            ..self
        }
    }

    /// When this pull request's checks were asked for last: the oldest read of its sources.
    /// `None` when none was.
    fn detailed_at(&self) -> Option<Timestamp> {
        let sources = self.sources?;

        [sources.statuses, sources.runs]
            .into_iter()
            .flatten()
            .map(|read| read.at)
            .min()
    }
}

/// The two sources of a pull request's checks, each read or not (#554, decision 4): the commit
/// statuses and the check runs. A source GitHub refused keeps what it read last of the same pull
/// request and commit, with that read's time ([`carried`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSources {
    pub statuses: Option<SourceRead>,
    pub runs: Option<SourceRead>,
}

/// What one source of the checks said, and when GitHub said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRead {
    pub checks: Checks,
    pub at: Timestamp,
}

impl CheckSources {
    /// The sources of `answer` as GitHub read them at `at`.
    pub fn read(answer: &CheckAnswer, at: Timestamp) -> Self {
        Self {
            statuses: answer.statuses.as_ref().map(|statuses| SourceRead {
                checks: checks_in(statuses, &[]),
                at,
            }),
            runs: answer.runs.as_ref().map(|runs| SourceRead {
                checks: checks_in(&[], runs),
                at,
            }),
        }
    }

    /// The checks of the sources read: one that fails fails them, as [`checks_of`] counts.
    /// `None` when neither was read.
    pub fn checks(&self) -> Option<Checks> {
        let read: Vec<Checks> = [self.statuses, self.runs]
            .into_iter()
            .flatten()
            .map(|read| read.checks)
            .collect();
        [Checks::Failing, Checks::Pending, Checks::Passing, Checks::None]
            .into_iter()
            .find(|checks| read.contains(checks))
    }

    /// Whether GitHub refused a source in this read.
    pub fn unreadable(&self) -> bool {
        self.statuses.is_none() || self.runs.is_none()
    }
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
                let (status, learned) = asked(
                    &mut Behind {
                        token: &token,
                        person: person.id,
                    },
                    &record,
                    None,
                )
                .await?;
                if lock.refresh().await? {
                    store.put(&key, &status, 7.days()).await?;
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
/// Launch, when it was checked during this Launch: a deploy changes nothing a card or the
/// Warnings show. A status of another shape is no status. The fallback can go a week after
/// #554's deploy, when every status under the old key has expired.
async fn kept(record: &BoxRecord) -> laravel::Result<Option<BoxStatus>> {
    let store = cache::store(STORE)?;
    if let Some(status) = store.get::<BoxStatus>(&key(record)?).await.unwrap_or(None) {
        return Ok(Some(status));
    }
    let legacy = format!("box-status:{}:{}", record.machine, record.target()?);
    let status: Option<BoxStatus> = store.get(&legacy).await.unwrap_or(None);

    Ok(status.filter(|status| status.checked_at.is_some_and(|at| at >= record.launched_at)))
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

/// How a status asks GitHub: the card's ask behind its answer ([`Behind`]), or the
/// `pull-refresh` tick's, which spends a launcher's budget and asks each question once a pass
/// (#554).
pub(crate) trait Asks {
    async fn pull(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<PullAnswer>>;
    async fn pulls_from_branch(&mut self, repository: &Repository, branch: &str) -> laravel::Result<Vec<PullAnswer>>;
    async fn recent_pulls(&mut self, repository: &Repository) -> laravel::Result<Vec<PullAnswer>>;
    async fn issue(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<Issue>>;
    /// The pull request's checks and review, with the sources the checks were read from when
    /// the asker tells them apart.
    async fn checks_and_review(
        &mut self,
        repository: &Repository,
        answer: &PullAnswer,
    ) -> laravel::Result<(Checks, Option<CheckSources>, Review)>;
    /// How many pull requests of one Box have their checks and review asked for in one ask, the
    /// Box's own among them. The others keep what the Box's last status read of them. `None`:
    /// all of them.
    fn details(&self) -> Option<usize> {
        None
    }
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

    async fn recent_pulls(&mut self, repository: &Repository) -> laravel::Result<Vec<PullAnswer>> {
        recent_pulls(self.token, self.person, repository).await
    }

    async fn issue(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<Issue>> {
        github::issue(self.token, repository, number).await
    }

    async fn checks_and_review(
        &mut self,
        repository: &Repository,
        answer: &PullAnswer,
    ) -> laravel::Result<(Checks, Option<CheckSources>, Review)> {
        let (checks, review) = checks_and_review(self.token, repository, answer).await?;

        Ok((checks, None, review))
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
/// requests. Nothing is written. When `asks` asks for the checks of fewer pull requests than need
/// them ([`Asks::details`]), the Box's own comes first and then those asked for longest ago; each
/// of the others keeps what `previous`, the Box's last status, read of its commit, with that
/// read's time (#554).
pub(crate) async fn asked(
    asks: &mut impl Asks,
    record: &BoxRecord,
    previous: Option<&BoxStatus>,
) -> laravel::Result<(BoxStatus, Vec<Learned>)> {
    let target = record.target()?;
    let repository = &target.repository;
    let own = match target.kind {
        TargetKind::PullRequest(number) => asks.pull(repository, number).await?.into_iter().collect(),
        _ => asks.pulls_from_branch(repository, &record.branch).await?,
    };
    let main = own.first().map(|answer| answer.number);
    let (answers, issue) = match target.kind {
        TargetKind::Issue(number) => {
            let recent = asks.recent_pulls(repository).await?;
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
    let answers: Vec<PullAnswer> = answers
        .into_iter()
        .enumerate()
        .filter(|(index, answer)| *index < PULLS || main == Some(answer.number))
        .map(|(_, answer)| answer)
        .collect();
    // What `previous` read of a pull request's commit, as the tick keeps it.
    let before = |answer: &PullAnswer| {
        previous.and_then(|previous| {
            previous
                .pulls
                .iter()
                .find(|before| before.number == answer.number && before.head_sha == answer.head.sha)
                .map(|before| before.clone().with_sources(previous.checked_at))
        })
    };
    let mut detailed: Vec<u64> = answers
        .iter()
        .filter(|answer| main == Some(answer.number) || answer.state == "open")
        .map(|answer| answer.number)
        .collect();
    if let Some(details) = asks.details() {
        // The Box's own first, then the oldest read; one never read before all.
        let mut by_age: Vec<(bool, Option<Timestamp>, usize, u64)> = answers
            .iter()
            .enumerate()
            .filter(|(_, answer)| detailed.contains(&answer.number))
            .map(|(index, answer)| {
                let read = before(answer).and_then(|before| before.detailed_at());
                (main != Some(answer.number), read, index, answer.number)
            })
            .collect();
        by_age.sort();
        detailed = by_age.into_iter().take(details).map(|(.., number)| number).collect();
    }

    let mut statuses = Vec::new();
    let mut learned = Vec::new();
    for answer in answers {
        let is_main = main == Some(answer.number);
        let needs_checks = is_main || answer.state == "open";
        if needs_checks && !detailed.contains(&answer.number) {
            learned.push(Learned::of(repository, &answer, None));
            let listed = status_of(answer.clone(), Checks::None, Review::Required);
            statuses.push(match before(&answer) {
                // The list's own fields are new; its checks, review and mergeability are not in it.
                Some(before) => PullStatus {
                    state: listed.state,
                    title: listed.title,
                    url: listed.url,
                    updated_at: listed.updated_at,
                    ..before
                },
                None => PullStatus {
                    sources: Some(CheckSources::default()),
                    ..listed
                },
            });
            continue;
        }
        statuses.push(if needs_checks {
            // A list leaves out `mergeable`, so the pull request is asked for itself...
            let answer = match target.kind {
                TargetKind::PullRequest(number) if answer.number == number => answer,
                _ => asks.pull(repository, answer.number).await?.unwrap_or(answer),
            };
            let (checks, sources, review) = asks.checks_and_review(repository, &answer).await?;
            // A source GitHub refused says nothing of the outcome.
            let known = sources.map_or(Some(checks), |sources| {
                sources.checks().filter(|_| !sources.unreadable())
            });
            learned.push(Learned::of(repository, &answer, known));
            PullStatus {
                sources,
                ..status_of(answer, checks, review)
            }
        } else {
            learned.push(Learned::of(repository, &answer, None));
            status_of(answer, Checks::None, Review::Required)
        });
    }
    let pull = statuses.iter().find(|status| main == Some(status.number)).cloned();

    let (issue_state, title) = match (&target.kind, issue) {
        (TargetKind::Issue(_), Some(issue)) => (Some(issue.state), Some(issue.title)),
        (TargetKind::PullRequest(_), _) if pull.is_some() => (None, pull.as_ref().map(|pull| pull.title.clone())),
        _ => (stale(None, record).issue_state, record.title.clone()),
    };

    Ok((
        BoxStatus {
            pull,
            pulls: statuses,
            issue_state,
            title,
            stale: false,
            checked_at: Some(now()),
            refreshing: false,
            github_hidden: false,
            github_refused: false,
        },
        learned,
    ))
}

/// `status` with each source of a pull request's checks that GitHub refused now taken from
/// `previous`, the Box's last status, when it read that source for the same pull request and
/// commit, with that read's time (#554). A status the card's ask wrote read both, as its `checks`
/// say, at its `checked_at`. Its `checks` are those of the sources then; with neither read they
/// are `none`, and [`PullStatus::checks_read_at`] says they were not read.
pub fn carried(mut status: BoxStatus, previous: Option<&BoxStatus>) -> BoxStatus {
    for pull in &mut status.pulls {
        let Some(sources) = &mut pull.sources else {
            continue;
        };
        let before = previous
            .into_iter()
            .flat_map(|previous| {
                previous
                    .pulls
                    .iter()
                    .map(|before| before.clone().with_sources(previous.checked_at))
            })
            .find(|before| before.number == pull.number && before.head_sha == pull.head_sha)
            .and_then(|before| before.sources);
        if let Some(before) = before {
            sources.statuses = sources.statuses.or(before.statuses);
            sources.runs = sources.runs.or(before.runs);
        }
        pull.checks = sources.checks().unwrap_or(Checks::None);
    }
    if let Some(main) = &status.pull {
        status.pull = status.pulls.iter().find(|pull| pull.number == main.number).cloned();
    }

    status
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
        sources: None,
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

/// A failure anywhere fails the checks; otherwise one still running keeps them pending. A source
/// GitHub refused counts as no check.
pub fn checks_of(answer: &CheckAnswer) -> Checks {
    checks_in(
        answer.statuses.as_deref().unwrap_or_default(),
        answer.runs.as_deref().unwrap_or_default(),
    )
}

fn checks_in(statuses: &[String], runs: &[CheckRun]) -> Checks {
    let failed_status = statuses
        .iter()
        .any(|state| matches!(state.as_str(), "failure" | "error"));
    let failed_run = runs.iter().any(|run| {
        matches!(
            run.conclusion.as_deref(),
            Some("failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure")
        )
    });
    if failed_status || failed_run {
        return Checks::Failing;
    }
    let running = statuses.iter().any(|state| state == "pending") || runs.iter().any(|run| run.status != "completed");
    if running {
        return Checks::Pending;
    }
    let passed = statuses.iter().any(|state| state == "success")
        || runs.iter().any(|run| run.conclusion.as_deref() == Some("success"));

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
            statuses: Some(statuses.iter().map(|state| (*state).to_owned()).collect()),
            runs: Some(runs),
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
