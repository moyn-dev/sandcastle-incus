//! Where a Box's pull request stands on GitHub (#419): its state, checks, review and whether it
//! merges, for the Box list, which loads it after the page rendered and again while it is open.
//! A pull request Box's is its own; an issue's or a repository's Box's are those opened from the
//! Box's branch, and an issue's also those from a follow-up branch, `issues/7-second-part` beside
//! `issues/7`. Another Box (#547) works on `box/<machine>`, which follows up no other Box's
//! branch, so each Box shows the pull requests of its own branch. GitHub failing never fails the answer: the last one known comes back,
//! marked stale.

use std::collections::BTreeMap;

use laravel::auth::social::Token;
use laravel::cache;
use laravel::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::actions::attention::{self, State};
use crate::actions::github::pulls::{self, CheckAnswer, PullAnswer, ReviewAnswer};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, IssueState, RateLimited, Repository};
use crate::actions::github_app;
use crate::actions::launch::TargetKind;
use crate::actions::task_outcomes::{self, Learned};
use crate::actions::visibility::Viewer;
use crate::config::box_token::BoxTokenMode;
use crate::models::{BoxRecord, TargetState, User};

/// The server and the queue worker share it, as they share the database.
const STORE: &str = "database";
/// An answer younger than this is given again without asking GitHub, so that tabs open on one
/// list do not each ask.
const FRESH_SECONDS: i64 = 20;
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
    /// GitHub did not answer now, so this is the last answer known, or what the Kitchen stored.
    pub stale: bool,
    /// When GitHub gave this answer. `None` when it never did.
    pub checked_at: Option<Timestamp>,
}

/// The Box's status for a person who sees the Box: GitHub's answer, asked with the person's
/// token, or given again from the last 20 seconds. Without any token of theirs, or when GitHub fails, the
/// last answer known, marked stale.
pub async fn of(viewer: &mut Viewer<'_>, record: &BoxRecord) -> laravel::Result<BoxStatus> {
    // An answer of another shape, from before a deploy, is no answer...
    let last = cached(record).await?;
    if let Some(last) = last.as_ref().filter(|last| fresh(last)) {
        return Ok(last.clone());
    }

    let asked = match token(viewer).await {
        Ok(token) => ask(&token, viewer.user.id, record).await,
        Err(error) => Err(error),
    };
    match asked {
        Ok(status) => Ok(status),
        Err(error) => {
            tracing::info!(machine = %record.machine, %error, "a Box's pull request status is stale");
            Ok(stale(last, record))
        }
    }
}

/// GitHub answered it in the last 20 seconds.
fn fresh(status: &BoxStatus) -> bool {
    status
        .checked_at
        .is_some_and(|at| now().duration_since(at).as_secs() < FRESH_SECONDS)
}

/// GitHub's answer now, kept for the next ask. An error is GitHub's or the token's.
async fn ask(token: &Token, person: u64, record: &BoxRecord) -> laravel::Result<BoxStatus> {
    let status = asked(token, person, record).await?;
    cache::store(STORE)?.put(&key(record)?, &status, 7.days()).await?;

    Ok(status)
}

/// The person's token. A session keeps one for an hour at most and hands it to a launch, while the Dashboard stays
/// open, so without it the one the MCP tools ask with is used: the newest sign-in's, or the person's grant.
async fn token(viewer: &mut Viewer<'_>) -> laravel::Result<Token> {
    match viewer.token().await {
        Ok(token) => Ok(token.clone()),
        Err(error) if error.is::<GitHubTokenNeeded>() => GitHubSource::Mcp.token(viewer.user).await,
        Err(error) => Err(error),
    }
}

/// The last status GitHub gave for the Box, from the cache alone: GitHub is not asked.
pub async fn cached(record: &BoxRecord) -> laravel::Result<Option<BoxStatus>> {
    Ok(cache::store(STORE)?.get(&key(record)?).await.unwrap_or(None))
}

/// How often the background tick `pull-statuses` runs.
pub const REFRESH_SECONDS: i64 = 150;
/// A Box whose status GitHub gave this recently, to an open Dashboard for example, is not asked
/// about again by the tick.
const RECENT_ENOUGH_SECONDS: i64 = 60;
/// A round stops asking once the statuses it got name this many open pull requests: each costs
/// GitHub up to four requests. The Boxes asked about longest ago go first, so the next round goes
/// on where this one stopped.
pub const ROUND_PULLS: usize = 20;
/// While this key is in the cache, GitHub limited the rate and no round asks it anything.
const BACKOFF_KEY: &str = "pull-statuses:backoff";
/// How long to wait after a rate limit that names no end.
const BACKOFF_SECONDS: i64 = 15 * 60;

/// The background tick (#551): asks GitHub again about the Boxes the `t3-attention` tick last saw
/// running, so the Warnings follow their pull requests without an open Dashboard. Each round asks
/// about [`ROUND_PULLS`] open pull requests at most, the Boxes asked about longest ago first, and
/// a rate limit ends the round and every round until GitHub's reset. A Box without a token
/// ([`background_token`]) is passed over; another failure is logged and the round goes on.
pub async fn refresh_running() -> laravel::Result<()> {
    let store = cache::store(STORE)?;
    if store.has(BACKOFF_KEY).await? {
        return Ok(());
    }
    let mut due = Vec::new();
    for record in BoxRecord::query().get().await? {
        if !matches!(attention::cached(&record).await?, Some(State::Running(_))) {
            continue;
        }
        let checked_at = cached(&record).await?.and_then(|status| status.checked_at);
        if checked_at.is_some_and(|at| now().duration_since(at).as_secs() < RECENT_ENOUGH_SECONDS) {
            continue;
        }
        due.push((checked_at, record));
    }
    due.sort_by_key(|(checked_at, record)| (*checked_at, record.id));

    let mut pulls = 0;
    for (_, record) in due {
        if pulls >= ROUND_PULLS {
            break;
        }
        let Some(user) = User::find(record.user_id).await? else {
            continue;
        };
        let token = match background_token(&user, &record).await {
            Ok(Some(token)) => token,
            Ok(None) => continue,
            Err(error) => {
                tracing::info!(machine = %record.machine, %error, "no token to refresh a Box's pull request status");
                continue;
            }
        };
        match ask(&token, user.id, &record).await {
            Ok(status) => pulls += status.pulls.iter().filter(|pull| is_open(pull.state)).count().max(1),
            Err(error) => {
                if let Some(limited) = error.downcast_ref::<RateLimited>() {
                    let seconds = limited
                        .reset
                        .map_or(BACKOFF_SECONDS, |reset| reset.as_second() - now().as_second())
                        .clamp(60, 60 * 60);
                    tracing::warn!(machine = %record.machine, seconds, "GitHub limited the rate: no pull request status is refreshed until its reset");
                    store.put(BACKOFF_KEY, true, seconds.seconds()).await?;
                    return Ok(());
                }
                tracing::warn!(machine = %record.machine, %error, "a Box's pull request status was not refreshed");
            }
        }
    }

    Ok(())
}

pub fn is_open(state: PullState) -> bool {
    matches!(state, PullState::Open | PullState::Draft)
}

/// The token the tick asks with for a Box: one that outlives a restart of the Kitchen and the
/// hour of a sign-in. In `app` mode the Kitchen's own App, for the Box's repository alone
/// ([`InstallationToken::as_pull_reader`]); in `launcher` mode the launcher's grant, which a
/// refresh keeps current; under simulated GitHub the launcher as their last sign-in gave them.
/// `None` when there is none: no App installed there, no grant.
///
/// [`InstallationToken::as_pull_reader`]: crate::actions::github_app::InstallationToken::as_pull_reader
async fn background_token(user: &User, record: &BoxRecord) -> laravel::Result<Option<Token>> {
    if github::is_simulated() {
        return Ok(Some(github::remembered_simulated(&user.login).await?.token()?));
    }
    if !BoxTokenMode::now().is_app() {
        return match GitHubSource::Mcp.token(user).await {
            Ok(token) => Ok(Some(token)),
            Err(error) if error.is::<GitHubTokenNeeded>() => Ok(None),
            Err(error) => Err(error),
        };
    }

    Ok(github_app::installation_token(&record.target()?.repository)
        .await?
        .ok()
        .map(|token| token.as_pull_reader()))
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
    });

    BoxStatus { stale: true, ..status }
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

/// One pull request's checks and review, asked again only when the pull request
/// changed, its checks were still running, or ten minutes passed: a check that is run again does
/// not change the pull request.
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
        Some(known) if known.0 != Checks::Pending => known,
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
