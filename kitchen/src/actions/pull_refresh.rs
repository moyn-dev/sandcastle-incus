//! The `pull-refresh` tick (#554): the pull request status of running Boxes, asked of GitHub in
//! the background with each launcher's own token, so the Warnings page and its count show a
//! failing pull request while no Box card asks for it.
//!
//! The tick reads and writes nothing of a status itself. For each Box it picks it runs the card's
//! own ask ([`pull_status::refresh_now`]), so a background refresh is a card of the launcher that
//! was open: the same lock, deadline, repository check, keys and failure handling. It adds only:
//!
//! - **Which Boxes.** Running Boxes of the kept listing (`sc::kept`, never a new `sc ls`) whose
//!   status is older than [`STALE_SECONDS`] and that it did not ask about within as long, the
//!   longest unread or untried first: at most [`PER_PASS`] a pass, [`PER_LAUNCHER`] of one launcher, [`IN_FLIGHT`]
//!   launchers at once. No Box is started once the pass is [`PASS_SECONDS`] old.
//! - **When.** Only where the launcher's card would ask now: [`pull_status::refresh_now`] passes
//!   the card's own gates (a fresh answer, a refusal or a card's failure within 30 seconds) and
//!   asks nothing where they hold.
//! - **With what.** Only the launcher's own token as it is now ([`github::own_token_now`]), read
//!   again before each Box, never renewed here, never the App's, never another person's. Without
//!   one the launcher's remaining Boxes are skipped, and a token that cannot be read (a grant
//!   written with another `APP_KEY`) skips only that launcher, logged once.
//! - **How much.** Each ask runs [`github::within_reserve`]: every request after the first is
//!   sent only when the answer before it said what is left of the token's rate limit and that it
//!   is more than a fifth of it. A launcher sends at most [`HOURLY`] requests an hour. After a
//!   stop at the reserve or a rate limit the launcher waits for the reset GitHub gave; after any
//!   other failure for a wait that doubles from a minute to half an hour. A wait is never
//!   shortened, except by a new token (a sign-in, a renewed grant), with which the person's card
//!   would ask at once: the wait was the old token's. The hour's budget stays.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

use futures_util::{StreamExt, stream};
use laravel::auth::social::Token;
use laravel::cache;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::actions::github::{self, RateLimited, Reserved, Spent};
use crate::actions::pull_status::{self, Asked};
use crate::actions::sc::{self, MachineState};
use crate::config::pull_refresh::PullRefresh;
use crate::models::{BoxRecord, User};

const STORE: &str = "database";
/// A status younger than this is not asked for again, nor a Box asked about within as long.
pub const STALE_SECONDS: i64 = 120;
/// Boxes asked about in one pass.
pub const PER_PASS: usize = 8;
/// Boxes of one launcher asked about in one pass, one after another.
pub const PER_LAUNCHER: usize = 2;
/// Launchers asked for at once.
pub const IN_FLIGHT: usize = 4;
/// No Box is started once a pass is this old.
pub const PASS_SECONDS: u64 = 8;
/// Requests a launcher's token may send in one hourly window.
pub const HOURLY: u32 = 600;
/// How long a stop without a reset time waits.
const RATE_WAIT_SECONDS: i64 = 60;
/// The first and the longest wait after any other failure.
const FIRST_WAIT_SECONDS: i64 = 60;
const LONGEST_WAIT_SECONDS: i64 = 30 * 60;

/// The background tick `pull-refresh`, unless `KITCHEN_PULL_REFRESH` turns it off.
pub async fn tick() -> laravel::Result<()> {
    if !laravel::config().section::<PullRefresh>().on {
        return Ok(());
    }
    let started = Instant::now();
    let launchers = picked(now()).await?;
    stream::iter(launchers)
        .map(|launcher| launcher.ask(started))
        .buffer_unordered(IN_FLIGHT)
        .collect::<Vec<()>>()
        .await;

    Ok(())
}

struct Launcher {
    user: User,
    hold: Hold,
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
        if checked_at.is_some_and(|at| younger(at, now)) {
            continue;
        }
        let tried: Option<Tried> = store.get(&tried_key(&record)).await.unwrap_or(None);
        // By the last read or try, so a Box whose ask keeps failing waits behind the others.
        due.push((checked_at.max(tried.as_ref().map(|tried| tried.at)), tried, record));
    }
    due.sort_by_key(|(last, _, record)| (*last, record.id));

    let mut launchers: Vec<Launcher> = Vec::new();
    let mut skipped = HashSet::new();
    let mut picked = 0;
    for (_, tried, record) in due {
        if picked == PER_PASS {
            break;
        }
        if skipped.contains(&record.user_id) {
            continue;
        }
        let index = match launchers.iter().position(|launcher| launcher.user.id == record.user_id) {
            Some(index) => index,
            None => match Launcher::of(record.user_id, now).await {
                Ok(Some(launcher)) => {
                    launchers.push(launcher);
                    launchers.len() - 1
                }
                Ok(None) => {
                    skipped.insert(record.user_id);
                    continue;
                }
                // One launcher's trouble stops no other launcher.
                Err(error) => {
                    tracing::warn!(user = record.user_id, %error, "a launcher is not asked for in the background");
                    skipped.insert(record.user_id);
                    continue;
                }
            },
        };
        // A try counts with the token it was made with: with a new one the card would ask at once.
        if tried.is_some_and(|tried| younger(tried.at, now) && launchers[index].hold.token == Some(tried.token)) {
            continue;
        }
        if launchers[index].records.len() < PER_LAUNCHER {
            launchers[index].records.push(record);
            picked += 1;
        }
    }

    Ok(launchers)
}

impl Launcher {
    /// The launcher, when they have a token of their own now and may ask.
    async fn of(user_id: u64, now: Timestamp) -> laravel::Result<Option<Self>> {
        let Some(user) = User::first_where(User::id.eq(user_id)).await? else {
            return Ok(None);
        };
        let Some(token) = own_token(&user).await else {
            return Ok(None);
        };
        let mut hold = Hold::of(user.id).await?;
        hold.adopt(&token);
        if hold.left(now) == 0 || hold.waits(now) {
            return Ok(None);
        }

        Ok(Some(Self {
            user,
            hold,
            records: Vec::new(),
        }))
    }

    /// Runs the card's ask for the launcher's Boxes one after another, until one fails or stops,
    /// the launcher has no token left, or the pass is too old.
    async fn ask(mut self, started: Instant) {
        for record in self.records {
            let left = self.hold.left(now());
            if started.elapsed() >= Duration::from_secs(PASS_SECONDS) || left == 0 {
                break;
            }
            // Read again for each Box: one that ran out while the Box before was asked about is
            // not sent, as a card would not send it.
            let Some(token) = own_token(&self.user).await else {
                break;
            };
            self.hold.adopt(&token);
            let (asked, spent) =
                github::within_reserve(left, pull_status::refresh_now(token, self.user.clone(), record.clone())).await;
            self.hold.spend(spent.requests, now());
            if !matches!(asked, Ok(Asked::Skipped))
                && let Err(error) = tried(&record, &self.hold).await
            {
                tracing::warn!(machine = %record.machine, %error, "a background ask was not noted");
            }
            match asked {
                // The card would not ask now, or another ask holds the Box.
                Ok(Asked::Skipped) => {}
                Ok(Asked::Answered) => {
                    self.hold.streak = 0;
                    // A refusal is kept at the reserve too, and ends the ask: no other may follow.
                    if spent.requests > 0 && spent.quota.is_none_or(|quota| quota.kept()) {
                        self.hold.failed(&laravel::Error::from(Reserved), spent, now());
                        break;
                    }
                }
                Ok(Asked::Failed(error)) => {
                    self.hold.failed(&error, spent, now());
                    break;
                }
                Err(error) => {
                    tracing::warn!(machine = %record.machine, %error, "a pull request status was not asked in the background");
                    break;
                }
            }
        }
        if let Err(error) = self.hold.save(self.user.id).await {
            tracing::warn!(user = self.user.id, %error, "a launcher's GitHub budget was not kept");
        }
    }
}

/// What a launcher's token may still send, kept in the database cache.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Hold {
    window_start: Option<Timestamp>,
    used: u32,
    until: Option<Timestamp>,
    streak: u32,
    /// A digest of the token the wait was learned with, never the token.
    #[serde(default)]
    token: Option<String>,
}

impl Hold {
    async fn of(launcher: u64) -> laravel::Result<Self> {
        let kept: Option<Self> = cache::store(STORE)?.get(&hold_key(launcher)).await.unwrap_or(None);

        Ok(kept.unwrap_or_default())
    }

    async fn save(&self, launcher: u64) -> laravel::Result<()> {
        cache::store(STORE)?.put(&hold_key(launcher), self, 1.days()).await
    }

    /// A wait is the token's it was learned with: with a new one (a sign-in, a renewed grant) the
    /// person's card would ask at once, and so does the tick. The hour's budget stays.
    fn adopt(&mut self, token: &Token) {
        let digest = digest(token);
        if self.token.as_deref() != Some(digest.as_str()) {
            self.until = None;
            self.streak = 0;
            self.token = Some(digest);
        }
    }

    fn waits(&self, now: Timestamp) -> bool {
        self.until.is_some_and(|until| until > now)
    }

    /// Requests left in the hourly window.
    fn left(&self, now: Timestamp) -> u32 {
        match self.window_start {
            Some(start) if now.duration_since(start).as_secs() < 3600 => HOURLY.saturating_sub(self.used),
            _ => HOURLY,
        }
    }

    fn spend(&mut self, requests: u32, now: Timestamp) {
        if self
            .window_start
            .is_none_or(|start| now.duration_since(start).as_secs() >= 3600)
        {
            self.window_start = Some(now);
            self.used = 0;
        }
        self.used += requests;
    }

    /// Waits until `until`, unless a wait already known lasts longer.
    fn wait_until(&mut self, until: Timestamp) {
        self.until = self.until.max(Some(until));
    }

    fn failed(&mut self, error: &laravel::Error, spent: Spent, now: Timestamp) {
        let reset = |reset: Option<Timestamp>| {
            reset
                .filter(|reset| *reset > now)
                .unwrap_or(now + RATE_WAIT_SECONDS.seconds())
        };
        if let Some(limited) = error.downcast_ref::<RateLimited>() {
            self.wait_until(reset(limited.reset));
        } else if !error.is::<Reserved>() {
            self.streak += 1;
            let wait = FIRST_WAIT_SECONDS
                .saturating_mul(1 << (self.streak - 1).min(10))
                .min(LONGEST_WAIT_SECONDS);
            self.wait_until(now + wait.seconds());
        }
        // An answer that left only the reserve, the failing one included, holds until its reset.
        // A stop without the rate limit in its answer stops only the pass: the hour's budget ends
        // on its own.
        if let Some(quota) = spent.quota.filter(|quota| quota.kept()) {
            self.wait_until(reset(quota.reset));
        }
    }
}

/// Launchers whose token could not be read, each logged once until it reads again.
static UNREADABLE: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(Mutex::default);

/// The launcher's own token as it is now. One that cannot be read skips only this launcher.
async fn own_token(user: &User) -> Option<Token> {
    let read = github::own_token_now(user).await;
    let mut unreadable = UNREADABLE.lock().unwrap_or_else(PoisonError::into_inner);
    match read {
        Ok(token) => {
            unreadable.remove(&user.id);
            token
        }
        Err(error) => {
            if unreadable.insert(user.id) {
                tracing::warn!(user = user.id, %error, "a launcher's GitHub token cannot be read, so the background skips them");
            }
            None
        }
    }
}

fn hold_key(launcher: u64) -> String {
    format!("pull-refresh:hold:{launcher}")
}

/// A digest of the token, never the token, to tell a new one from the one before.
fn digest(token: &Token) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(&token.access))
}

fn tried_key(record: &BoxRecord) -> String {
    format!("pull-refresh:tried:{}", record.id)
}

/// When the pass last asked about a Box, and with which token ([`digest`]).
#[derive(Serialize, Deserialize)]
struct Tried {
    at: Timestamp,
    token: String,
}

/// Notes when the pass asked about the Box, so one whose status is not kept (a refusal, a failure)
/// is not asked about again with the same token within [`STALE_SECONDS`], and then waits behind
/// the Boxes asked about longer ago.
async fn tried(record: &BoxRecord, hold: &Hold) -> laravel::Result<()> {
    let tried = Tried {
        at: now(),
        token: hold.token.clone().unwrap_or_default(),
    };
    cache::store(STORE)?.put(&tried_key(record), &tried, 1.days()).await
}

fn younger(at: Timestamp, now: Timestamp) -> bool {
    now.duration_since(at).as_secs() < STALE_SECONDS
}

fn now() -> Timestamp {
    Timestamp::from(laravel::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::github::Quota;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + seconds).unwrap()
    }

    fn server_error() -> laravel::Error {
        laravel::Error::msg("GitHub answered 502")
    }

    #[test]
    fn a_wait_is_never_shortened() {
        let mut hold = Hold::default();
        let limited = laravel::Error::from(RateLimited { reset: Some(at(600)) });
        hold.failed(&limited, Spent::default(), at(0));
        assert_eq!(hold.until, Some(at(600)));

        hold.failed(&server_error(), Spent::default(), at(10));
        assert_eq!(hold.until, Some(at(600)), "a minute's backoff");
        hold.failed(&laravel::Error::from(Reserved), Spent::default(), at(20));
        assert_eq!(hold.until, Some(at(600)), "a stop that names no reset");
        let sooner = laravel::Error::from(RateLimited { reset: Some(at(100)) });
        hold.failed(&sooner, Spent::default(), at(30));
        assert_eq!(hold.until, Some(at(600)), "an earlier reset");
    }

    #[test]
    fn a_failure_after_an_answer_at_the_reserve_waits_for_its_reset() {
        let mut hold = Hold::default();
        let spent = Spent {
            requests: 1,
            quota: Some(Quota {
                remaining: 900,
                limit: 5000,
                reset: Some(at(1200)),
            }),
        };
        hold.failed(&server_error(), spent, at(0));

        assert_eq!(hold.until, Some(at(1200)), "the reset, not a minute's backoff");
        assert_eq!(hold.streak, 1);
    }

    #[test]
    fn a_secondary_limit_at_the_reserve_waits_for_the_later_reset() {
        let mut hold = Hold::default();
        let spent = Spent {
            requests: 1,
            quota: Some(Quota {
                remaining: 900,
                limit: 5000,
                reset: Some(at(1800)),
            }),
        };
        let secondary = laravel::Error::from(RateLimited { reset: Some(at(60)) });
        hold.failed(&secondary, spent, at(0));

        assert_eq!(hold.until, Some(at(1800)), "the reserve's reset, not Retry-After");
    }
}
