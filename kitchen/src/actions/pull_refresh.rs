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
//! - **With what.** Only the launcher's own token as it is now ([`github::own_token_now`]), never
//!   renewed here, never the App's, never another person's. Without one the launcher is skipped.
//! - **How much.** Each ask runs [`github::within_reserve`]: every request after the first is
//!   sent only when the answer before it said what is left of the token's rate limit and that it
//!   is more than a fifth of it. A launcher sends at most [`HOURLY`] requests an hour. After a
//!   stop at the reserve or a rate limit the launcher waits for the reset GitHub gave; after any
//!   other failure for a wait that doubles from a minute to half an hour. A wait is never
//!   shortened.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use futures_util::{StreamExt, stream};
use laravel::auth::social::Token;
use laravel::cache;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::actions::github::{self, RateLimited, Reserved, Spent};
use crate::actions::pull_status;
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
    token: Token,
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
        let tried: Option<Timestamp> = store.get(&tried_key(&record)).await.unwrap_or(None);
        if [checked_at, tried].into_iter().flatten().any(|at| younger(at, now)) {
            continue;
        }
        // By the last read or try, so a Box whose ask keeps failing waits behind the others.
        due.push((checked_at.max(tried), record));
    }
    due.sort_by_key(|(last, record)| (*last, record.id));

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
    /// The launcher, when they have a token of their own now and may ask.
    async fn of(user_id: u64, now: Timestamp) -> laravel::Result<Option<Self>> {
        let Some(user) = User::first_where(User::id.eq(user_id)).await? else {
            return Ok(None);
        };
        let Some(token) = github::own_token_now(&user).await? else {
            return Ok(None);
        };
        let hold = Hold::of(user.id).await?;
        if hold.left(now) == 0 || hold.waits(now) {
            return Ok(None);
        }

        Ok(Some(Self {
            user,
            token,
            hold,
            records: Vec::new(),
        }))
    }

    /// Runs the card's ask for the launcher's Boxes one after another, until one fails or stops,
    /// or the pass is too old.
    async fn ask(mut self, started: Instant) {
        for record in self.records {
            let left = self.hold.left(now());
            if started.elapsed() >= Duration::from_secs(PASS_SECONDS) || left == 0 {
                break;
            }
            if let Err(error) = tried(&record).await {
                tracing::warn!(machine = %record.machine, %error, "a background ask was not noted");
                break;
            }
            let machine = record.machine.clone();
            let (asked, spent) = github::within_reserve(
                left,
                pull_status::refresh_now(self.token.clone(), self.user.clone(), record),
            )
            .await;
            self.hold.spend(spent.requests, now());
            match asked {
                Ok(None) => {
                    self.hold.streak = 0;
                    // A refusal is kept at the reserve too, and ends the ask: no other may follow.
                    if spent.requests > 0 && spent.quota.is_none_or(|quota| quota.kept()) {
                        self.hold.failed(&laravel::Error::from(Reserved), spent, now());
                        break;
                    }
                }
                Ok(Some(error)) => {
                    self.hold.failed(&error, spent, now());
                    break;
                }
                Err(error) => {
                    tracing::warn!(%machine, %error, "a pull request status was not asked in the background");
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
}

impl Hold {
    async fn of(launcher: u64) -> laravel::Result<Self> {
        let kept: Option<Self> = cache::store(STORE)?.get(&hold_key(launcher)).await.unwrap_or(None);

        Ok(kept.unwrap_or_default())
    }

    async fn save(&self, launcher: u64) -> laravel::Result<()> {
        cache::store(STORE)?.put(&hold_key(launcher), self, 1.days()).await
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

fn hold_key(launcher: u64) -> String {
    format!("pull-refresh:hold:{launcher}")
}

fn tried_key(record: &BoxRecord) -> String {
    format!("pull-refresh:tried:{}", record.id)
}

/// Notes when the pass asked about the Box, so one whose status is not kept (a refusal, a failure)
/// is not asked about again within [`STALE_SECONDS`], and then waits behind the Boxes asked about
/// longer ago.
async fn tried(record: &BoxRecord) -> laravel::Result<()> {
    cache::store(STORE)?.put(&tried_key(record), now(), 1.days()).await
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
