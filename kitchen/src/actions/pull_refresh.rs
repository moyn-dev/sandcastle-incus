//! The `pull-refresh` tick (#554): the pull request status of running Boxes, asked of GitHub in
//! the background with each launcher's own token, so the Warnings page and its count show a
//! failing pull request while no Box card asks for it. It is the only code that asks GitHub for
//! pull requests in the background; the card's ask behind `/boxes/{machine}/status` stays as it
//! was.
//!
//! - **What it asks about.** Running Boxes of the kept listing (`sc::kept`, never a new `sc ls`)
//!   whose status is older than [`STALE_SECONDS`] and that it did not ask about within as long,
//!   oldest first: at most [`PER_PASS`] a pass, [`PER_LAUNCHER`] of one launcher, and
//!   [`IN_FLIGHT`] launchers at once, each Box's asks within [`ASK_SECONDS`]. No Box is started
//!   once the pass is [`PASS_SECONDS`] old; the rest wait for the next.
//! - **What it reads.** One Box's whole status, read as the card reads it (`pull_status::asked`):
//!   every pull request the status names, with its checks and review. Anything less, a failure,
//!   the deadline or the budget, publishes nothing, and the Box keeps its status with its age.
//! - **With what.** Only the launcher's own token as it is now ([`github::own_token_now`]), never
//!   renewed here, never the App's, never another person's. A launcher without one is skipped,
//!   and their statuses keep their age.
//! - **How much.** Each launcher has a [`Budget`] in the database cache (`pull-refresh:<id>`):
//!   [`HOURLY`] requests in a fixed hourly window and [`IN_FIVE_MINUTES`] in any five minutes,
//!   each reserved before it is sent, and a Box starts only with [`BOX_REQUESTS`] left, as many
//!   as its read can take. Each answer's rate limit is read before the next request: below a
//!   fifth of GitHub's hourly limit for the token ([`Quota::kept`]) the launcher waits for its
//!   reset, and an answer without it stops the launcher for the pass. A rate limit waits for its
//!   reset, or a minute; a server error or a timeout doubles a wait from a minute to half an
//!   hour; no wait shortens a longer one; a `401` rejects that token for good. A pass asks each
//!   question once per launcher, so their Boxes of one repository or pull request share the
//!   answers.
//! - **What it writes.** Nothing while it asks. [`Asked::publish`] checks that the Box record
//!   still has the Launch it asked for and the launcher the token it asked with, then writes the
//!   launcher's answer for the repository with the time it was asked, never over a newer one, and
//!   the Box's status only while that newest answer allows and no newer status is kept.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, stream};
use laravel::auth::social::Token;
use laravel::cache;
use laravel::task;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::actions::github::pulls::{self, BudgetSpent, CheckRun, PullAnswer, ReviewAnswer};
use crate::actions::github::{self, GitHubTokenNeeded, Issue, Quota, RateLimited, Repository, RepositoryAccess};
use crate::actions::pull_status::{self, Asks, BoxStatus};
use crate::actions::sc::{self, MachineState};
use crate::actions::task_outcomes::Learned;
use crate::actions::visibility;
use crate::config::pull_refresh::PullRefresh;
use crate::models::{BoxRecord, User};

/// The server, the worker and the scheduler share it.
const STORE: &str = "database";
/// A status younger than this is not asked for again, nor a Box asked about within as long.
pub const STALE_SECONDS: i64 = 120;
/// Boxes asked about in one pass.
pub const PER_PASS: usize = 8;
/// Boxes of one launcher asked about in one pass.
pub const PER_LAUNCHER: usize = 2;
/// Launchers asked for at once: each asks for their Boxes one after another.
pub const IN_FLIGHT: usize = 4;
/// How long the asks about one Box may take: the busiest, an issue's Box with ten open pull
/// requests, sends [`BOX_REQUESTS`] one after another, at about half a second each.
pub const ASK_SECONDS: i64 = 25;
/// The most requests one Box's read sends: the repository, its pull requests and, for an issue,
/// the repository's newest ones and the issue, then four for each of [`pull_status::PULLS`].
pub const BOX_REQUESTS: u32 = 4 + 4 * pull_status::PULLS as u32;
/// No Box is started once a pass is this old.
pub const PASS_SECONDS: u64 = 8;
/// Requests a launcher's token may send in one hourly window.
pub const HOURLY: u32 = 600;
/// Requests a launcher's token may send in any five minutes: twice [`BOX_REQUESTS`] and more, so
/// a busy Box leaves room for another.
pub const IN_FIVE_MINUTES: usize = 100;
/// How long a rate limit without a reset time waits.
const RATE_WAIT_SECONDS: i64 = 60;
/// The first and the longest wait after a server error or a timeout.
const FIRST_WAIT_SECONDS: i64 = 60;
const LONGEST_WAIT_SECONDS: i64 = 30 * 60;
/// How long a launcher's budget is kept: longer than any token lives, so a rejected one stays
/// rejected.
const BUDGET_DAYS: i64 = 7;

/// The background tick `pull-refresh`: one pass, asked and then published, unless
/// `KITCHEN_PULL_REFRESH` turns it off.
pub async fn tick() -> laravel::Result<()> {
    if !laravel::config().section::<PullRefresh>().on {
        return Ok(());
    }
    for asked in ask().await? {
        if let Err(error) = asked.publish().await {
            tracing::warn!(%error, "a pull request status asked in the background was not kept");
        }
    }

    Ok(())
}

/// What GitHub answered one pass's asks, written nowhere yet but the launchers' budgets.
pub async fn ask() -> laravel::Result<Vec<Asked>> {
    let started = Instant::now();
    let launchers = picked(now()).await?;
    let asked: Vec<Vec<Asked>> = stream::iter(launchers)
        .map(|launcher| launcher.ask(started))
        .buffer_unordered(IN_FLIGHT)
        .collect()
        .await;

    Ok(asked.into_iter().flatten().collect())
}

/// What GitHub said of one Box.
#[derive(Debug)]
pub enum Outcome {
    /// Its pull requests, every one read, with their checks as the card reads them: a source of
    /// the checks the token may not read counts as no check.
    Found(BoxStatus),
    /// No pull request was made for its target yet.
    NoPull(BoxStatus),
    /// GitHub refuses the launcher the repository: the refusal is stored, and it hides the
    /// launcher's own GitHub fields (`visibility::stored`).
    Refused,
}

/// One Box's answer, to be published.
#[derive(Debug)]
pub struct Asked {
    record: BoxRecord,
    launcher: User,
    fingerprint: String,
    access: RepositoryAccess,
    /// When the repository was asked about.
    access_at: Timestamp,
    outcome: Outcome,
    learned: Vec<Learned>,
}

impl Asked {
    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// Keeps the answer when the Box record still has the Launch it was asked for and the
    /// launcher the token it was asked with: first the launcher's answer for the repository, with
    /// the time it was asked and never over a newer one, then the status, only while that newest
    /// answer allows and no newer status is kept. A status is written holding the lock the card's
    /// ask writes under, and nothing is undone: a relaunch after the check leaves the status under
    /// the old Launch's key, and a refusal stored after it hides the status wherever it is read
    /// (`visibility::stored`). Whether the status was kept.
    pub async fn publish(self) -> laravel::Result<bool> {
        let repository = self.record.target()?.repository;
        let status = match &self.outcome {
            Outcome::Refused => {
                if self.fenced().await? {
                    visibility::store(self.launcher.id, &repository, self.access, self.access_at).await?;
                }
                return Ok(false);
            }
            Outcome::Found(status) | Outcome::NoPull(status) => status,
        };
        let store = cache::store(STORE)?;
        let key = pull_status::key(&self.record)?;
        let lock = store.lock(&format!("{key}:refreshing"), 10.seconds());
        let kept = lock
            .get(|| async {
                if !self.fenced().await? {
                    return Ok(false);
                }
                let stored = visibility::store(self.launcher.id, &repository, self.access, self.access_at).await?;
                if stored.refuses() {
                    return Ok(false);
                }
                let newer = pull_status::cached(&self.record)
                    .await?
                    .and_then(|kept| kept.checked_at)
                    .is_some_and(|at| status.checked_at.is_none_or(|checked_at| at > checked_at));
                if newer {
                    return Ok(false);
                }
                store.put(&key, &status, 7.days()).await?;
                store.forget(&pull_status::failed_key(&key)).await?;
                Ok(true)
            })
            .await?
            // A card asks for the Box now, and its answer is newer.
            .unwrap_or(false);
        if kept {
            pull_status::record_learned(&self.record, &self.learned).await;
        }

        Ok(kept)
    }

    /// Whether the Box record still has the Launch the answer was asked for and the launcher the
    /// token it was asked with.
    async fn fenced(&self) -> laravel::Result<bool> {
        let Some(record) = BoxRecord::first_where(BoxRecord::id.eq(self.record.id)).await? else {
            return Ok(false);
        };
        if record.launched_at != self.record.launched_at {
            return Ok(false);
        }
        let token = github::own_token_now(&self.launcher).await?;

        Ok(token.as_ref().map(fingerprint).as_deref() == Some(self.fingerprint.as_str()))
    }
}

/// A launcher whose Boxes a pass asks about, with the token it asks with.
struct Launcher {
    user: User,
    token: Token,
    budget: Budget,
    records: Vec<BoxRecord>,
}

/// The running Boxes the pass asks about, by launcher, oldest status first.
async fn picked(now: Timestamp) -> laravel::Result<Vec<Launcher>> {
    let running: HashSet<String> = sc::kept()
        .await?
        .machines
        .unwrap_or_default()
        .into_iter()
        .filter(|machine| machine.state == MachineState::Running)
        .map(|machine| machine.name)
        .collect();
    if running.is_empty() {
        return Ok(Vec::new());
    }
    let store = cache::store(STORE)?;
    let mut due = Vec::new();
    for record in BoxRecord::query().get().await? {
        if !running.contains(&record.machine) || record.target().is_err() {
            continue;
        }
        let checked_at = pull_status::cached(&record).await?.and_then(|status| status.checked_at);
        let tried: Option<Timestamp> = store.get(&tried_key(&record)).await.unwrap_or(None);
        if [checked_at, tried].into_iter().flatten().any(|at| younger(at, now)) {
            continue;
        }
        due.push((checked_at, record));
    }
    due.sort_by_key(|(checked_at, record)| (*checked_at, record.id));

    let mut launchers: Vec<Launcher> = Vec::new();
    let mut skipped = HashSet::new();
    let mut picked = 0;
    for (_, record) in due {
        if picked == PER_PASS {
            break;
        }
        if skipped.contains(&record.user_id) {
            continue;
        }
        let index = match launchers.iter().position(|launcher| launcher.user.id == record.user_id) {
            Some(index) => index,
            None => match Launcher::of(record.user_id, now).await? {
                Some(launcher) => {
                    launchers.push(launcher);
                    launchers.len() - 1
                }
                None => {
                    skipped.insert(record.user_id);
                    continue;
                }
            },
        };
        if launchers[index].records.len() < PER_LAUNCHER {
            launchers[index].records.push(record);
            picked += 1;
        }
    }

    Ok(launchers)
}

impl Launcher {
    /// The launcher, when they have a token of their own now and their budget lets it ask.
    async fn of(user_id: u64, now: Timestamp) -> laravel::Result<Option<Self>> {
        let Some(user) = User::first_where(User::id.eq(user_id)).await? else {
            return Ok(None);
        };
        let Some(token) = github::own_token_now(&user).await? else {
            return Ok(None);
        };
        let budget = Budget::of(user.id).await?;
        if !budget.lets_ask(&fingerprint(&token), now) || budget.room(now) < BOX_REQUESTS {
            return Ok(None);
        }

        Ok(Some(Self {
            user,
            token,
            budget,
            records: Vec::new(),
        }))
    }

    /// Asks about the launcher's Boxes one after another, until one fails or the pass is too old.
    async fn ask(self, started: Instant) -> Vec<Asked> {
        let fingerprint = fingerprint(&self.token);
        let mut asks = LauncherAsks::new(self.user.id, self.token, self.budget);
        let mut asked = Vec::new();
        for record in self.records {
            if started.elapsed() >= Duration::from_secs(PASS_SECONDS) || asks.budget.room(now()) < BOX_REQUESTS {
                break;
            }
            if let Err(error) = tried(&record).await {
                tracing::warn!(machine = %record.machine, %error, "a background ask was not noted");
                break;
            }
            let answer = task::timeout(ASK_SECONDS.seconds(), ask_box(&mut asks, &record))
                .await
                .and_then(|answer| answer);
            match answer {
                Ok(((access, access_at), outcome, learned)) => {
                    asks.budget.answered();
                    asked.push(Asked {
                        record,
                        launcher: self.user.clone(),
                        fingerprint: fingerprint.clone(),
                        access,
                        access_at,
                        outcome,
                        learned,
                    });
                }
                Err(error) => {
                    tracing::info!(machine = %record.machine, %error, "a pull request status was not asked in the background");
                    asks.budget.failed(&error, &fingerprint, now());
                    break;
                }
            }
        }
        if let Err(error) = asks.budget.save(self.user.id).await {
            tracing::warn!(user = self.user.id, %error, "a launcher's GitHub budget was not kept");
        }

        asked
    }
}

/// The repository first, and the Box's whole status only when the launcher may read it.
async fn ask_box(
    asks: &mut LauncherAsks,
    record: &BoxRecord,
) -> laravel::Result<((RepositoryAccess, Timestamp), Outcome, Vec<Learned>)> {
    let repository = record.target()?.repository;
    let access = asks.access(&repository).await?;
    if access.0 < RepositoryAccess::Read {
        return Ok((access, Outcome::Refused, Vec::new()));
    }
    let (status, learned) = pull_status::asked(asks, record).await?;
    let outcome = match status.pulls.is_empty() {
        true => Outcome::NoPull(status),
        false => Outcome::Found(status),
    };

    Ok((access, outcome, learned))
}

/// A launcher's asks in one pass: each request is reserved from their budget before it is sent,
/// and each question is asked once, its answer given to every Box of theirs that asks it again.
struct LauncherAsks {
    launcher: u64,
    token: Token,
    budget: Budget,
    access: HashMap<String, (RepositoryAccess, Timestamp)>,
    pulls: HashMap<(String, u64), Option<PullAnswer>>,
    branches: HashMap<(String, String), Vec<PullAnswer>>,
    recent: HashMap<String, Vec<PullAnswer>>,
    issues: HashMap<(String, u64), Option<Issue>>,
    statuses: HashMap<(String, String), Vec<String>>,
    runs: HashMap<(String, String), Vec<CheckRun>>,
    reviews: HashMap<(String, u64), Vec<ReviewAnswer>>,
    /// An answer came without its rate limit: nothing more is sent this pass.
    blind: bool,
}

fn named(repository: &Repository) -> String {
    repository.to_string().to_ascii_lowercase()
}

impl LauncherAsks {
    fn new(launcher: u64, token: Token, budget: Budget) -> Self {
        Self {
            launcher,
            token,
            budget,
            access: HashMap::new(),
            pulls: HashMap::new(),
            branches: HashMap::new(),
            recent: HashMap::new(),
            issues: HashMap::new(),
            statuses: HashMap::new(),
            runs: HashMap::new(),
            reviews: HashMap::new(),
            blind: false,
        }
    }

    /// Takes one request from the budget, and keeps it taken, before it is sent. None once GitHub
    /// said the launcher's rate limit is down to its reserve, or did not say it.
    async fn reserve(&mut self) -> laravel::Result<()> {
        let now = now();
        let reserved = !self.blind && self.budget.lets_now(now) && self.budget.reserve(now);
        self.budget.save(self.launcher).await?;
        if !reserved {
            return Err(BudgetSpent.into());
        }

        Ok(())
    }

    /// One request, reserved before it is sent, and what GitHub said of the rate limit in its
    /// answer: below the reserve the launcher waits, and without it (outside simulated GitHub,
    /// which says none) the launcher sends nothing more this pass.
    async fn send<T>(&mut self, request: impl Future<Output = laravel::Result<T>>) -> laravel::Result<T> {
        self.reserve().await?;
        let (answer, quota) = github::noting_quota(request).await;
        match quota {
            Some(quota) => self.budget.noted(quota, now()),
            None if !github::is_simulated() => self.blind = true,
            None => {}
        }
        answer
    }

    /// The launcher's access to the repository, and when GitHub was asked.
    async fn access(&mut self, repository: &Repository) -> laravel::Result<(RepositoryAccess, Timestamp)> {
        let key = named(repository);
        if let Some(known) = self.access.get(&key) {
            return Ok(*known);
        }
        let at = now();
        let token = self.token.clone();
        let access = (self.send(github::repository_access(&token, repository)).await?, at);
        self.access.insert(key, access);

        Ok(access)
    }
}

impl Asks for LauncherAsks {
    async fn pull(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<PullAnswer>> {
        let key = (named(repository), number);
        if let Some(known) = self.pulls.get(&key) {
            return Ok(known.clone());
        }
        let token = self.token.clone();
        let answer = self.send(pulls::pull(&token, repository, number)).await?;
        self.pulls.insert(key, answer.clone());

        Ok(answer)
    }

    async fn pulls_from_branch(&mut self, repository: &Repository, branch: &str) -> laravel::Result<Vec<PullAnswer>> {
        let key = (named(repository), branch.to_owned());
        if let Some(known) = self.branches.get(&key) {
            return Ok(known.clone());
        }
        let token = self.token.clone();
        let answers = self.send(pulls::pulls_from_branch(&token, repository, branch)).await?;
        self.branches.insert(key, answers.clone());

        Ok(answers)
    }

    async fn recent_pulls(&mut self, repository: &Repository) -> laravel::Result<Vec<PullAnswer>> {
        let key = named(repository);
        if let Some(known) = self.recent.get(&key) {
            return Ok(known.clone());
        }
        let token = self.token.clone();
        let answers = self.send(pulls::recent_pulls(&token, repository)).await?;
        self.recent.insert(key, answers.clone());

        Ok(answers)
    }

    async fn issue(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<Issue>> {
        let key = (named(repository), number);
        if let Some(known) = self.issues.get(&key) {
            return Ok(known.clone());
        }
        let token = self.token.clone();
        let issue = self.send(github::issue(&token, repository, number)).await?;
        self.issues.insert(key, issue.clone());

        Ok(issue)
    }

    async fn statuses(&mut self, repository: &Repository, sha: &str) -> laravel::Result<Vec<String>> {
        let key = (named(repository), sha.to_owned());
        if let Some(known) = self.statuses.get(&key) {
            return Ok(known.clone());
        }
        let token = self.token.clone();
        let statuses = self.send(pulls::statuses(&token, repository, sha)).await?;
        self.statuses.insert(key, statuses.clone());

        Ok(statuses)
    }

    async fn check_runs(&mut self, repository: &Repository, sha: &str) -> laravel::Result<Vec<CheckRun>> {
        let key = (named(repository), sha.to_owned());
        if let Some(known) = self.runs.get(&key) {
            return Ok(known.clone());
        }
        let token = self.token.clone();
        let runs = self.send(pulls::check_runs(&token, repository, sha)).await?;
        self.runs.insert(key, runs.clone());

        Ok(runs)
    }

    async fn reviews(&mut self, repository: &Repository, number: u64) -> laravel::Result<Vec<ReviewAnswer>> {
        let key = (named(repository), number);
        if let Some(known) = self.reviews.get(&key) {
            return Ok(known.clone());
        }
        let token = self.token.clone();
        let reviews = self.send(pulls::reviews(&token, repository, number)).await?;
        self.reviews.insert(key, reviews.clone());

        Ok(reviews)
    }
}

/// What a launcher's token may still send, and why it waits (`pull-refresh:<user id>`).
#[derive(Debug, Default, Serialize, Deserialize)]
struct Budget {
    /// The start of the hourly window and the requests reserved in it.
    window_start: Option<Timestamp>,
    used: u32,
    /// When each request of the last five minutes was reserved.
    recent: Vec<Timestamp>,
    /// No request is sent before then: a rate limit, or a wait after failures.
    backoff_until: Option<Timestamp>,
    /// Server errors and timeouts in a row.
    streak: u32,
    /// The fingerprint of a token GitHub answered `401` to, which is never used again.
    rejected: Option<String>,
}

impl Budget {
    async fn of(launcher: u64) -> laravel::Result<Self> {
        // A budget of another shape, from before a deploy, is a new one.
        let kept: Option<Self> = cache::store(STORE)?.get(&budget_key(launcher)).await.unwrap_or(None);

        Ok(kept.unwrap_or_default())
    }

    async fn save(&self, launcher: u64) -> laravel::Result<()> {
        cache::store(STORE)?
            .put(&budget_key(launcher), self, BUDGET_DAYS.days())
            .await
    }

    fn lets_ask(&self, fingerprint: &str, now: Timestamp) -> bool {
        self.lets_now(now) && self.rejected.as_deref() != Some(fingerprint)
    }

    fn lets_now(&self, now: Timestamp) -> bool {
        self.backoff_until.is_none_or(|until| until <= now)
    }

    /// Requests left now in both the hour and the last five minutes.
    fn room(&self, now: Timestamp) -> u32 {
        let hour = match self.window_start {
            Some(start) if now.duration_since(start).as_secs() < 3600 => HOURLY.saturating_sub(self.used),
            _ => HOURLY,
        };
        let recent = self
            .recent
            .iter()
            .filter(|at| now.duration_since(**at).as_secs() < 300)
            .count();

        hour.min(IN_FIVE_MINUTES.saturating_sub(recent) as u32)
    }

    /// Waits until `until`, unless a wait already known lasts longer.
    fn wait_until(&mut self, until: Timestamp) {
        self.backoff_until = self.backoff_until.max(Some(until));
    }

    /// GitHub said what is left of the token's hourly limit: below [`Quota::kept`], the launcher's
    /// pages keep the rest, and the tick waits for the limit's reset, or a minute.
    fn noted(&mut self, quota: Quota, now: Timestamp) {
        if !quota.kept() {
            return;
        }
        let reset = quota.reset.filter(|reset| *reset > now);
        self.wait_until(reset.unwrap_or(now + RATE_WAIT_SECONDS.seconds()));
    }

    /// Takes one request, when the hour and the last five minutes have one left.
    fn reserve(&mut self, now: Timestamp) -> bool {
        if self
            .window_start
            .is_none_or(|start| now.duration_since(start).as_secs() >= 3600)
        {
            self.window_start = Some(now);
            self.used = 0;
        }
        self.recent.retain(|at| now.duration_since(*at).as_secs() < 300);
        if self.used >= HOURLY || self.recent.len() >= IN_FIVE_MINUTES {
            return false;
        }
        self.used += 1;
        self.recent.push(now);

        true
    }

    fn answered(&mut self) {
        self.streak = 0;
    }

    fn failed(&mut self, error: &laravel::Error, fingerprint: &str, now: Timestamp) {
        if error.is::<BudgetSpent>() {
            return;
        }
        if let Some(limited) = error.downcast_ref::<RateLimited>() {
            let reset = limited.reset.filter(|reset| *reset > now);
            self.wait_until(reset.unwrap_or(now + RATE_WAIT_SECONDS.seconds()));
            return;
        }
        if error.is::<GitHubTokenNeeded>() {
            self.rejected = Some(fingerprint.to_owned());
            return;
        }
        self.streak += 1;
        let wait = FIRST_WAIT_SECONDS
            .saturating_mul(1 << (self.streak - 1).min(10))
            .min(LONGEST_WAIT_SECONDS);
        self.wait_until(now + wait.seconds());
    }
}

fn budget_key(launcher: u64) -> String {
    format!("pull-refresh:{launcher}")
}

fn tried_key(record: &BoxRecord) -> String {
    format!(
        "pull-refresh:tried:{}:{}",
        record.id,
        record.launched_at.as_millisecond()
    )
}

/// Notes that the pass asks about the Box, so a Box whose answer is not kept (a refusal, a
/// failure) is not asked about again within [`STALE_SECONDS`].
async fn tried(record: &BoxRecord) -> laravel::Result<()> {
    cache::store(STORE)?
        .put(&tried_key(record), now(), STALE_SECONDS.seconds())
        .await
}

fn younger(at: Timestamp, now: Timestamp) -> bool {
    now.duration_since(at).as_secs() < STALE_SECONDS
}

/// A token's fingerprint, which stands for it in the budget and the publishing fence: the first
/// 16 hex digits of its SHA-256. The token itself is never kept.
fn fingerprint(token: &Token) -> String {
    Sha256::digest(token.access.as_bytes())
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn now() -> Timestamp {
    Timestamp::from(laravel::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    #[test]
    fn a_budget_spends_100_in_any_five_minutes_and_600_an_hour() {
        let mut budget = Budget::default();
        assert!((0..100).all(|_| budget.reserve(at(0))));
        assert!(!budget.reserve(at(299)), "the 101st within five minutes");
        assert!(budget.reserve(at(300)), "five minutes on");

        // A window that carried 599 over from a burst at its start has one left.
        let mut budget = Budget {
            window_start: Some(at(0)),
            used: HOURLY - 1,
            ..Budget::default()
        };
        assert!(budget.reserve(at(1800)));
        assert!(!budget.reserve(at(2400)), "the 601st within the hour");
        assert!(budget.reserve(at(3600)), "the next window");
    }

    #[test]
    fn failures_wait_from_a_minute_doubling_to_half_an_hour() {
        let mut budget = Budget::default();
        let error = || laravel::Error::msg("GitHub answered HTTP 502");
        let mut waits = Vec::new();
        for _ in 0..7 {
            budget.failed(&error(), "f", at(0));
            waits.push(budget.backoff_until.unwrap().as_second() - at(0).as_second());
        }
        assert_eq!(waits, [60, 120, 240, 480, 960, 1800, 1800]);
        budget.answered();
        budget.failed(&error(), "f", at(2000));
        assert_eq!(
            budget.backoff_until,
            Some(at(2060)),
            "an answer starts again from a minute"
        );
    }

    #[test]
    fn no_wait_shortens_a_reset_github_gave() {
        let mut budget = Budget::default();
        let quota = Quota {
            remaining: 999,
            limit: 5_000,
            reset: Some(at(600)),
        };
        budget.noted(quota, at(0));
        budget.failed(&laravel::Error::msg("GitHub answered HTTP 502"), "f", at(1));
        assert_eq!(budget.backoff_until, Some(at(600)), "after a server error");
        let limited = RateLimited { reset: Some(at(120)) };
        budget.failed(&limited.into(), "f", at(2));
        assert_eq!(budget.backoff_until, Some(at(600)), "after a shorter rate limit");
    }

    #[test]
    fn a_box_starts_only_with_room_for_its_whole_read() {
        let mut budget = Budget::default();
        assert_eq!(budget.room(at(0)), IN_FIVE_MINUTES as u32);
        for _ in 0..(IN_FIVE_MINUTES as u32 - BOX_REQUESTS + 1) {
            assert!(budget.reserve(at(0)));
        }
        assert!(budget.room(at(0)) < BOX_REQUESTS);
        assert_eq!(budget.room(at(300)), IN_FIVE_MINUTES as u32, "five minutes on");
    }
}
