//! The `pull-refresh` tick (#554): the pull request status of running Boxes, asked of GitHub in
//! the background with each launcher's own token, so the Warnings page and its count show a
//! failing pull request while no Box card asks for it. It is the only code that asks GitHub for
//! pull requests in the background; the card's ask behind `/boxes/{machine}/status` stays as it
//! was.
//!
//! - **What it asks about.** Running Boxes of the kept listing (`sc::kept`, never a new `sc ls`)
//!   whose status is older than [`STALE_SECONDS`] and that it did not ask about within as long,
//!   oldest first: at most [`PER_PASS`] a pass, [`PER_LAUNCHER`] of one launcher, and
//!   [`IN_FLIGHT`] launchers at once. No Box is started once the pass is [`PASS_SECONDS`] old;
//!   the rest wait for the next.
//! - **What it reads.** One Box's whole status, read as the card reads it (`pull_status::asked`):
//!   every pull request the status names, with its checks and review. Anything less, a failure,
//!   the deadline or the budget, publishes nothing, and the Box keeps its status with its age.
//! - **With what.** Only the launcher's own token as it is now ([`github::own_token_now`]), never
//!   renewed here, never the App's, never another person's. A launcher without one is skipped,
//!   and their statuses keep their age.
//! - **How much.** Each launcher has a [`Budget`] in the database cache (`pull-refresh:<id>`):
//!   [`HOURLY`] requests in a fixed hourly window and [`IN_FIVE_MINUTES`] in any five minutes,
//!   each reserved before it is sent. A Box's read is admitted in two steps, each against its
//!   exact requests: its lists, then, from what they list and the checks kept, its pull requests'
//!   details. Each step has [`REQUEST_SECONDS`] for each of its requests. A Box whose details do
//!   not fit what is left is read no further. Each answer's rate limit is read before the next
//!   request: down to a fifth of GitHub's hourly limit for the token ([`Quota::kept`]) the
//!   launcher waits for its reset, and an answer without it stops the launcher for the pass. A
//!   rate limit waits for its reset, or a minute; a server error or a timeout doubles a wait from
//!   a minute to half an hour; no wait shortens a longer one; a `401` rejects that token for good
//!   and discards everything the launcher's pass read with it.
//! - **What it writes.** Nothing while it asks. [`Asked::publish`] checks that the Box record
//!   still has the Launch it asked for and the launcher the token it asked with, not rejected
//!   since, then writes the launcher's answer for the repository with the time it was asked,
//!   never over a newer one, and the Box's status only while that newest answer allows and the
//!   status kept was read before it (`pull_status::keep`).

use std::collections::HashSet;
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
/// How long each request of a Box's read may take, on average: GitHub answers in about half a
/// second. A step of the read has this for each of its requests, so the busiest read, of
/// [`MOST_REQUESTS`], has 96 seconds.
pub const REQUEST_SECONDS: i64 = 2;
/// The most requests one Box's read sends: the repository, its pull requests and, for an issue,
/// the repository's newest ones and the issue, then four for each pull request it names, ten
/// and its own older one beside them.
pub const MOST_REQUESTS: u32 = 4 + 4 * (pull_status::PULLS as u32 + 1);
/// No Box is started once a pass is this old.
pub const PASS_SECONDS: u64 = 8;
/// Requests a launcher's token may send in one hourly window.
pub const HOURLY: u32 = 600;
/// Requests a launcher's token may send in any five minutes: twice [`MOST_REQUESTS`] and more, so
/// the busiest Box leaves room for another.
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
    /// launcher the token it was asked with, which GitHub has not rejected since: first the
    /// launcher's answer for the repository, with the time it was asked and never over a newer
    /// one, then the status, only while that newest answer allows and the status kept was read
    /// before it (`pull_status::keep`). A status is written holding the lock the card's ask
    /// writes under, and nothing is undone: a relaunch after the check leaves the status under the
    /// old Launch's key, and a refusal stored after it hides the status wherever it is read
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
                if !pull_status::keep(&self.record, status).await? {
                    return Ok(false);
                }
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
    /// token it was asked with, which GitHub has not answered `401` to since.
    async fn fenced(&self) -> laravel::Result<bool> {
        let Some(record) = BoxRecord::first_where(BoxRecord::id.eq(self.record.id)).await? else {
            return Ok(false);
        };
        if record.launched_at != self.record.launched_at {
            return Ok(false);
        }
        if Budget::of(self.launcher.id).await?.rejected.as_deref() == Some(self.fingerprint.as_str()) {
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
        if !budget.lets_ask(&fingerprint(&token), now) || budget.room(now) == 0 {
            return Ok(None);
        }

        Ok(Some(Self {
            user,
            token,
            budget,
            records: Vec::new(),
        }))
    }

    /// Asks about the launcher's Boxes one after another, until one fails, the budget has no room
    /// for the next or the pass is too old. A token GitHub rejects discards every answer it gave
    /// in the pass.
    async fn ask(self, started: Instant) -> Vec<Asked> {
        let fingerprint = fingerprint(&self.token);
        let mut asks = LauncherAsks::new(self.user.id, self.token, self.budget);
        let mut asked = Vec::new();
        for record in self.records {
            if started.elapsed() >= Duration::from_secs(PASS_SECONDS) {
                break;
            }
            if let Err(error) = tried(&record).await {
                tracing::warn!(machine = %record.machine, %error, "a background ask was not noted");
                break;
            }
            let answer = ask_box(&mut asks, &record).await;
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
                    if error.is::<GitHubTokenNeeded>() {
                        asked.clear();
                    }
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

/// The repository and the Box's lists first, then, when the launcher may read it and the budget
/// has room for every detail they call for, the Box's whole status. Each step is admitted against
/// its exact requests, and has [`REQUEST_SECONDS`] for each.
async fn ask_box(
    asks: &mut LauncherAsks,
    record: &BoxRecord,
) -> laravel::Result<((RepositoryAccess, Timestamp), Outcome, Vec<Learned>)> {
    let repository = record.target()?.repository;
    let requests = 1 + pull_status::list_requests(record)?;
    asks.admit(requests)?;
    let (access, listing) = task::timeout(deadline(requests), list_box(asks, record, &repository)).await??;
    let Some(listing) = listing else {
        return Ok((access, Outcome::Refused, Vec::new()));
    };
    let requests = listing.requests();
    asks.admit(requests)?;
    let (status, learned) = task::timeout(deadline(requests), listing.read(asks)).await??;
    let outcome = match status.pulls.is_empty() {
        true => Outcome::NoPull(status),
        false => Outcome::Found(status),
    };

    Ok((access, outcome, learned))
}

/// The launcher's access to the repository, and the Box's lists when it may read it.
async fn list_box(
    asks: &mut LauncherAsks,
    record: &BoxRecord,
    repository: &Repository,
) -> laravel::Result<((RepositoryAccess, Timestamp), Option<pull_status::Listing>)> {
    let access = asks.access(repository).await?;
    if access.0 < RepositoryAccess::Read {
        return Ok((access, None));
    }

    Ok((access, Some(pull_status::listed(asks, record).await?)))
}

/// How long a step of `requests` requests may take.
fn deadline(requests: u32) -> laravel::time::Span {
    (REQUEST_SECONDS * i64::from(requests.max(1))).seconds()
}

/// A launcher's asks in one pass: each request is reserved from their budget before it is sent.
/// Each Box asks its own questions, so every answer in its status is as new as its read: none
/// is another Box's, read earlier in the pass.
struct LauncherAsks {
    launcher: u64,
    token: Token,
    budget: Budget,
    /// An answer came without its rate limit: nothing more is sent this pass.
    blind: bool,
}

impl LauncherAsks {
    fn new(launcher: u64, token: Token, budget: Budget) -> Self {
        Self {
            launcher,
            token,
            budget,
            blind: false,
        }
    }

    /// Whether the budget has room for all of a step's `requests` now: a step it cannot finish is
    /// not started.
    fn admit(&self, requests: u32) -> laravel::Result<()> {
        if self.blind || !self.budget.lets_now(now()) || self.budget.room(now()) < requests {
            return Err(BudgetSpent.into());
        }

        Ok(())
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
        let at = now();
        let token = self.token.clone();

        Ok((self.send(github::repository_access(&token, repository)).await?, at))
    }
}

impl Asks for LauncherAsks {
    async fn pull(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<PullAnswer>> {
        let token = self.token.clone();
        self.send(pulls::pull(&token, repository, number)).await
    }

    async fn pulls_from_branch(&mut self, repository: &Repository, branch: &str) -> laravel::Result<Vec<PullAnswer>> {
        let token = self.token.clone();
        self.send(pulls::pulls_from_branch(&token, repository, branch)).await
    }

    async fn recent_pulls(&mut self, repository: &Repository) -> laravel::Result<(Vec<PullAnswer>, Timestamp)> {
        let at = now();
        let token = self.token.clone();

        Ok((self.send(pulls::recent_pulls(&token, repository)).await?, at))
    }

    async fn issue(&mut self, repository: &Repository, number: u64) -> laravel::Result<Option<Issue>> {
        let token = self.token.clone();
        self.send(github::issue(&token, repository, number)).await
    }

    async fn statuses(&mut self, repository: &Repository, sha: &str) -> laravel::Result<Vec<String>> {
        let token = self.token.clone();
        self.send(pulls::statuses(&token, repository, sha)).await
    }

    async fn check_runs(&mut self, repository: &Repository, sha: &str) -> laravel::Result<Vec<CheckRun>> {
        let token = self.token.clone();
        self.send(pulls::check_runs(&token, repository, sha)).await
    }

    async fn reviews(&mut self, repository: &Repository, number: u64) -> laravel::Result<Vec<ReviewAnswer>> {
        let token = self.token.clone();
        self.send(pulls::reviews(&token, repository, number)).await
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
    fn a_fifth_of_the_limit_left_is_the_launchers() {
        let mut budget = Budget::default();
        let quota = Quota {
            remaining: 1_000,
            limit: 5_000,
            reset: Some(at(600)),
        };
        budget.noted(quota, at(0));
        assert_eq!(budget.backoff_until, Some(at(600)), "exactly a fifth left");
        let mut budget = Budget::default();
        budget.noted(
            Quota {
                remaining: 1_001,
                ..quota
            },
            at(0),
        );
        assert_eq!(budget.backoff_until, None);
    }

    #[test]
    fn the_room_comes_back_five_minutes_on() {
        let mut budget = Budget::default();
        assert_eq!(budget.room(at(0)), IN_FIVE_MINUTES as u32);
        for _ in 0..(IN_FIVE_MINUTES as u32 - MOST_REQUESTS + 1) {
            assert!(budget.reserve(at(0)));
        }
        assert!(budget.room(at(0)) < MOST_REQUESTS);
        assert_eq!(budget.room(at(300)), IN_FIVE_MINUTES as u32, "five minutes on");
    }

    #[test]
    fn the_busiest_read_has_time_for_each_request_at_half_a_second_and_more() {
        // An issue's Box: the repository, its branch, the 100 newest, the issue, then ten follow-up
        // pull requests and its own older one, four requests each.
        assert_eq!(MOST_REQUESTS, 48);
        // Each step has time for its own requests at a second each, twice GitHub's usual, so the
        // details of the busiest read (44) fit, which 25 seconds for a whole read (48 at 0.55 s)
        // did not.
        for requests in [1, 4, 44, MOST_REQUESTS] {
            assert!(deadline(requests).get_seconds() >= i64::from(requests), "{requests}");
        }
        assert!(deadline(4).get_seconds() + deadline(44).get_seconds() <= 100, "bounded");
    }
}
