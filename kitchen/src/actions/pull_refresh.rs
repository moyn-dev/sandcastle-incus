//! The `pull-refresh` tick (#554): the pull request status of running Boxes, asked of GitHub in
//! the background with each launcher's own token, so the Warnings page and its count show a
//! failing pull request while no Box card asks for it.
//!
//! The tick reads and writes nothing of a status itself. For each Box it picks it runs the card's
//! own ask ([`pull_status::refresh_now`]), so a background refresh is a card of the launcher that
//! was open: the same lock, deadline, repository check, keys and failure handling. Beside a status
//! younger than [`STALE_SECONDS`], which a teammate's card keeps fresh, that ask is the
//! launcher's access alone and writes no status. It adds only:
//!
//! - **Which Boxes.** Running Boxes of the kept listing (`sc::kept`, never a new `sc ls`) whose
//!   launcher's own read ([`pull_status::launcher_read_at`]: the status, no later than their
//!   allow) is older than [`STALE_SECONDS`] and that it did not ask about within as long, the
//!   longest unread or untried first: at most [`PER_PASS`] a pass, [`PER_LAUNCHER`] of one launcher, [`IN_FLIGHT`]
//!   launchers at once. No Box is started once the pass is [`PASS_SECONDS`] old.
//! - **When.** Only where the launcher's card would ask now ([`pull_status::card_would_ask`]: no
//!   fresh answer, no refusal and no card's failure within 30 seconds). A Box it would not ask
//!   about is not picked and takes no place in the pass, and [`pull_status::refresh_now`] checks
//!   again before it asks.
//! - **With what.** Only the launcher's own token as it is now ([`github::own_token_now`]), read
//!   again before each Box, never renewed here, never the App's, never another person's. Without
//!   one the launcher's remaining Boxes are skipped, and a token that cannot be read (a grant
//!   written with another `APP_KEY`) skips only that launcher, logged once.
//! - **How much.** Judged between asks, never within one: an ask once started runs to its end as
//!   a card's does, and only GitHub's own answers (a rate limit, a `401`) or the deadline end it.
//!   Each ask is [`github::counted`]. The next starts only when the last answer before it said
//!   what is left of the token's rate limit and that it is more than a fifth of it, and while the
//!   launcher has sent fewer than [`HOURLY`] requests this hour. One ask (48 requests at most)
//!   can run past either. After an answer at the reserve or a rate limit the launcher waits for
//!   the reset GitHub gave, whatever token they have then: GitHub counts the person, not the
//!   token. After any other failure the wait doubles from a minute to half an hour, and a new
//!   token (a sign-in, a renewed grant) ends it, as the person's card would ask at once with it.
//!   No wait is shortened otherwise.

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

use crate::actions::github::{self, Quota, RateLimited, Spent};
use crate::actions::pull_status::{self, Asked};
use crate::actions::sc::{self, MachineState};
use crate::config::pull_refresh::PullRefresh;
use crate::models::{BoxRecord, User};

const STORE: &str = "database";
/// A launcher's read younger than this is not asked for again, nor a Box asked about within as long.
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
    let passes: Vec<Pass> = stream::iter(launchers)
        .map(|launcher| launcher.ask(started))
        .buffer_unordered(IN_FLIGHT)
        .filter(|pass| std::future::ready(pass.picked > 0))
        .collect()
        .await;
    // A pass with nothing due logs nothing: it comes every 10 seconds.
    if !passes.is_empty() {
        tracing::info!(
            launchers = passes.len(),
            boxes_asked = passes.iter().map(|pass| pass.asked).sum::<u32>(),
            requests = passes.iter().map(|pass| pass.requests).sum::<u32>(),
            "the background refresh pass"
        );
    }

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
        // The launcher's own read, not the status's age: a teammate's card keeps the status fresh
        // while the launcher's allow, which shows them its warnings, ages (ADR-0007).
        let read_at = pull_status::launcher_read_at(&record).await?;
        if read_at.is_some_and(|at| younger(at, now)) {
            continue;
        }
        let tried: Option<Tried> = store.get(&tried_key(&record)).await.unwrap_or(None);
        // By the last read or try, so a Box whose ask keeps failing waits behind the others.
        due.push((read_at.max(tried.as_ref().map(|tried| tried.at)), tried, record));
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
                    noted(Trouble::Setup, record.user_id, false);
                    launchers.push(launcher);
                    launchers.len() - 1
                }
                Ok(None) => {
                    noted(Trouble::Setup, record.user_id, false);
                    skipped.insert(record.user_id);
                    continue;
                }
                // One launcher's trouble stops no other launcher.
                Err(error) => {
                    if noted(Trouble::Setup, record.user_id, true) {
                        tracing::warn!(user = record.user_id, %error, "a launcher is not asked for in the background");
                    }
                    skipped.insert(record.user_id);
                    continue;
                }
            },
        };
        if launchers[index].records.len() == PER_LAUNCHER {
            continue;
        }
        // A try counts with the token it was made with: with a new one the card would ask at once.
        if tried.is_some_and(|tried| younger(tried.at, now) && launchers[index].hold.token == Some(tried.token)) {
            continue;
        }
        // A Box the launcher's card would not ask about now takes no place: the next due Box does.
        match pull_status::card_would_ask(&record).await {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                tracing::warn!(machine = %record.machine, %error, "a Box is not asked about in the background");
                continue;
            }
        }
        launchers[index].records.push(record);
        picked += 1;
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

    /// Runs the card's ask for the launcher's Boxes one after another, until one fails, the last
    /// answer leaves the launcher only their reserve or does not say, the launcher has no token or
    /// hour's budget left, or the pass is too old. Each is checked before an ask, never within it.
    async fn ask(mut self, started: Instant) -> Pass {
        let mut pass = Pass {
            picked: self.records.len(),
            ..Pass::default()
        };
        for record in std::mem::take(&mut self.records) {
            if started.elapsed() >= Duration::from_secs(PASS_SECONDS) {
                pass.ended = Ended::PassTooOld;
                break;
            }
            if self.hold.left(now()) == 0 {
                pass.ended = Ended::HourlyCap;
                break;
            }
            // Read again for each Box: one that ran out while the Box before was asked about is
            // not sent, as a card would not send it.
            let Some(token) = own_token(&self.user).await else {
                pass.ended = Ended::NoToken;
                break;
            };
            self.hold.adopt(&token);
            if self.hold.waits(now()) {
                pass.ended = Ended::Waiting;
                break;
            }
            let (asked, spent) = github::counted(pull_status::refresh_now(self.user.clone(), record.clone())).await;
            self.hold.spend(spent.requests, now());
            pass.requests += spent.requests;
            if spent.quota.is_some() {
                pass.quota = spent.quota;
            }
            match asked {
                Ok(Asked::Skipped) => pass.skipped += 1,
                _ => pass.asked += 1,
            }
            // An ask of the launcher's access alone read no status: the status is still due.
            if !matches!(asked, Ok(Asked::Skipped | Asked::Renewed))
                && let Err(error) = tried(&record, &self.hold).await
            {
                tracing::warn!(machine = %record.machine, %error, "a background ask was not noted");
            }
            let next = match asked {
                // The card would not ask now, or another ask holds the Box.
                Ok(Asked::Skipped) => true,
                Ok(Asked::Answered | Asked::Renewed) => {
                    self.hold.streak = 0;
                    true
                }
                Ok(Asked::Failed(error)) => {
                    self.hold.failed(&error, now());
                    false
                }
                Err(error) => {
                    tracing::warn!(machine = %record.machine, %error, "a pull request status was not asked in the background");
                    false
                }
            };
            let answered = self.hold.answered(spent, now());
            if !next {
                pass.ended = Ended::Failure;
                break;
            }
            if !answered {
                pass.ended = match spent.quota {
                    None => Ended::MissingHeader,
                    Some(_) => Ended::Reserve,
                };
                break;
            }
        }
        if let Err(error) = self.hold.save(self.user.id).await {
            tracing::warn!(user = self.user.id, %error, "a launcher's GitHub budget was not kept");
        }
        // A launcher with no Box due this pass logs nothing.
        if pass.picked == 0 {
            return pass;
        }
        let now = now();
        let until = |until: Option<Timestamp>| until.filter(|until| *until > now).map(tracing::field::display);
        tracing::info!(
            user = self.user.id,
            boxes_picked = pass.picked,
            boxes_asked = pass.asked,
            boxes_skipped = pass.skipped,
            requests = pass.requests,
            remaining = pass.quota.map(|quota| quota.remaining),
            limit = pass.quota.map(|quota| quota.limit),
            ended = pass.ended.word(),
            rate_until = until(self.hold.rate_until),
            backoff_until = until(self.hold.backoff_until),
            "a launcher's background refresh pass"
        );

        pass
    }
}

/// What one launcher's part of a pass did, for its log line.
#[derive(Debug, Default)]
struct Pass {
    picked: usize,
    /// Boxes whose ask ran, answered or failed.
    asked: u32,
    /// Boxes the card would not ask about by then, or whose lock another ask held.
    skipped: u32,
    requests: u32,
    /// What the last answer that said so said of the rate limit.
    quota: Option<Quota>,
    ended: Ended,
}

/// Why a launcher's asks in a pass ended.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// Every picked Box was asked about.
    #[default]
    Done,
    Failure,
    /// The last answer left the launcher only their reserve.
    Reserve,
    /// The last answer did not say what is left of the rate limit.
    MissingHeader,
    HourlyCap,
    NoToken,
    /// A wait came into force with the token read before the next Box.
    Waiting,
    PassTooOld,
}

impl Ended {
    fn word(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failure => "failure",
            Self::Reserve => "reserve",
            Self::MissingHeader => "missing-rate-limit-header",
            Self::HourlyCap => "hourly-cap",
            Self::NoToken => "no-token",
            Self::Waiting => "waiting",
            Self::PassTooOld => "pass-too-old",
        }
    }
}

/// What a launcher's token may still send, kept in the database cache.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Hold {
    window_start: Option<Timestamp>,
    used: u32,
    /// The backoff after a failure, the token's: a new token ends it.
    #[serde(default)]
    backoff_until: Option<Timestamp>,
    /// GitHub's reset after an answer at the reserve or a rate limit, the person's whatever their
    /// token.
    #[serde(default)]
    rate_until: Option<Timestamp>,
    streak: u32,
    /// A digest of the token the backoff was learned with, never the token.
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

    /// The backoff is the token's it was learned with: with a new one (a sign-in, a renewed
    /// grant) the person's card would ask at once, and so does the tick. GitHub's reset and the
    /// hour's budget stay.
    fn adopt(&mut self, token: &Token) {
        let digest = digest(token);
        if self.token.as_deref() != Some(digest.as_str()) {
            self.backoff_until = None;
            self.streak = 0;
            self.token = Some(digest);
        }
    }

    fn waits(&self, now: Timestamp) -> bool {
        self.backoff_until.max(self.rate_until).is_some_and(|until| until > now)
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

    /// After a failed ask: a rate limit waits for its reset, any other failure backs off.
    fn failed(&mut self, error: &laravel::Error, now: Timestamp) {
        if let Some(limited) = error.downcast_ref::<RateLimited>() {
            self.rate_until = self.rate_until.max(Some(reset(limited.reset, now)));
        } else {
            self.streak += 1;
            let wait = FIRST_WAIT_SECONDS
                .saturating_mul(1 << (self.streak - 1).min(10))
                .min(LONGEST_WAIT_SECONDS);
            self.backoff_until = self.backoff_until.max(Some(now + wait.seconds()));
        }
    }

    /// Whether another ask may start after one that spent `spent`: its last answer said what is
    /// left of the rate limit, and that it is more than the reserve. An answer at the reserve
    /// holds the launcher until its reset. One that did not say stops only the pass.
    fn answered(&mut self, spent: Spent, now: Timestamp) -> bool {
        if spent.requests == 0 {
            return true;
        }
        match spent.quota {
            None => false,
            Some(quota) if quota.kept() => {
                self.rate_until = self.rate_until.max(Some(reset(quota.reset, now)));
                false
            }
            Some(_) => true,
        }
    }
}

/// GitHub's reset, or a minute from now when it gave none that is later.
fn reset(reset: Option<Timestamp>, now: Timestamp) -> Timestamp {
    reset
        .filter(|reset| *reset > now)
        .unwrap_or(now + RATE_WAIT_SECONDS.seconds())
}

/// What keeps a launcher from being asked for, logged once until it clears.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Trouble {
    /// Their token cannot be read.
    Token,
    /// Anything else of theirs failed: reading their record or their budget.
    Setup,
}

static NOTED: LazyLock<Mutex<HashSet<(Trouble, u64)>>> = LazyLock::new(Mutex::default);

/// Notes whether `trouble` holds for the launcher now, and says whether it is new, to be logged.
fn noted(trouble: Trouble, launcher: u64, holds: bool) -> bool {
    let mut noted = NOTED.lock().unwrap_or_else(PoisonError::into_inner);
    match holds {
        true => noted.insert((trouble, launcher)),
        false => {
            noted.remove(&(trouble, launcher));
            false
        }
    }
}

/// The launcher's own token as it is now. One that cannot be read skips only this launcher.
async fn own_token(user: &User) -> Option<Token> {
    match github::own_token_now(user).await {
        Ok(token) => {
            noted(Trouble::Token, user.id, false);
            token
        }
        Err(error) => {
            if noted(Trouble::Token, user.id, true) {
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
        hold.failed(&limited, at(0));

        hold.failed(&server_error(), at(10));
        assert!(hold.waits(at(599)), "a minute's backoff");
        let sooner = laravel::Error::from(RateLimited { reset: Some(at(100)) });
        hold.failed(&sooner, at(30));
        assert!(hold.waits(at(599)), "an earlier reset");
        assert!(!hold.waits(at(600)));
    }

    #[test]
    fn an_answer_at_the_reserve_waits_for_its_reset_after_a_failure_too() {
        let mut hold = Hold::default();
        let spent = Spent {
            requests: 1,
            quota: Some(Quota {
                remaining: 900,
                limit: 5000,
                reset: Some(at(1200)),
            }),
        };
        hold.failed(&server_error(), at(0));

        assert!(!hold.answered(spent, at(0)));
        assert!(hold.waits(at(1199)), "the reset, not a minute's backoff");
        assert_eq!(hold.streak, 1);
    }

    #[test]
    fn a_new_token_ends_the_backoff_but_not_githubs_reset() {
        let token = |access: &str| Token {
            access: access.to_owned(),
            refresh: None,
            expires_at: None,
            scopes: Vec::new(),
        };
        let mut hold = Hold::default();
        hold.adopt(&token("one"));
        hold.failed(&server_error(), at(0));
        hold.adopt(&token("two"));
        assert!(!hold.waits(at(1)), "the backoff was the old token's");

        hold.failed(&laravel::Error::from(RateLimited { reset: Some(at(600)) }), at(1));
        hold.adopt(&token("three"));
        assert!(hold.waits(at(599)), "GitHub counts the person");
    }
}
