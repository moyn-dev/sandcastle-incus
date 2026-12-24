//! The Dashboard's stream (#567): one server-sent event stream per tab, which sends the cards
//! and panels whose `v` changed. Nothing new is stored: every [`Pace::frame_every`] the stream
//! builds its viewer's frame from stored state (`actions::cards`) and compares it with what it
//! sent. It runs no `sc` and asks GitHub no data.
//!
//! A stream is a page that asks again. At open and every [`Pace::recheck_after`] it reads the
//! stored session and the person again, and asks GitHub what a request of the page asks: what
//! the person may do with each repository the view needs (their own Boxes' too, whose GitHub
//! fields follow the answer), and the membership for the T3 part (`actions::reach`). Each ask is
//! a task of its own with its own deadline and number, so a late answer never replaces a newer
//! one and an ask that hangs holds up no other. Each frame is decided from the answers that count
//! at that moment, right before it is sent: a live answer counts for the terminal's
//! [`Pace::github_tolerance`], then what it allowed is hidden. A refusal counts at once; a
//! departure from the organization or a session that is gone ends the stream.
//!
//! Events: `frame` (complete, the first of every connection), `update` (changed cards, `order`
//! when it changed, changed panels), `ping {version, authorized_at}` and `end {reason}`, after
//! which the page reloads, or for `reauth` opens a new connection. Each frame, update and ping
//! carries `authorized_at`, when the newest recheck settled, which the page holds what it shows
//! for at most 45 seconds after. A connection lasts [`Pace::lifetime`] at most, so the session is
//! checked by the auth middleware and its cookie renewed at least that often, whatever the
//! session driver. A server that stops ends the stream without `end`, and the page reconnects.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt, Shared};
use futures_util::stream;
use laravel::auth::Auth;
use laravel::auth::social::Token;
use laravel::config::Section;
use laravel::config::session::Driver;
use laravel::context::Context;
use laravel::db::{self, col, values};
use laravel::http::sse::{Event, EventStream};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::actions::archives;
use crate::actions::box_list::View;
use crate::actions::boxes::Access;
use crate::actions::cards::{self, Frame, Samples, Scope, Statuses, T3Allowed, scope};
use crate::actions::github::{self, GitHubSource, RateLimited, Repository, RepositoryAccess};
use crate::actions::others_counts::{self, Others};
use crate::actions::reach::{self, Reach, TokenFrom};
use crate::actions::visibility::{self, Viewer};
use crate::config::herdr::Herdr;
use crate::http::handlers::home::DashboardQuery;
use crate::models::{BoxRecord, User};

/// The times of a stream, as it reads them when it opens.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// How often a frame is built and compared.
    pub frame_every: Duration,
    /// How long after one access ask the next one starts: the fastest of the polls it replaced.
    pub recheck_after: Duration,
    /// How long one access ask may take.
    pub ask_limit: Duration,
    /// How long the last live decision holds while GitHub does not answer: the web terminal's.
    pub github_tolerance: Duration,
    pub ping_every: Duration,
    /// How long one connection lasts before it ends with `end {reason:"reauth"}`.
    pub lifetime: Duration,
    /// How many GitHub asks a person's streams may make in an hour together: the recheck
    /// interval stretches past [`Pace::recheck_after`] when the repositories need more.
    pub asks_per_hour: u32,
}

impl Pace {
    pub const PRODUCTION: Self = Self {
        frame_every: Duration::from_secs(1),
        recheck_after: Duration::from_secs(30),
        ask_limit: Duration::from_secs(10),
        github_tolerance: super::terminal_socket::GITHUB_TOLERANCE,
        ping_every: Duration::from_secs(15),
        lifetime: Duration::from_secs(15 * 60),
        asks_per_hour: 600,
    };

    /// How long one recheck lasts for `asks` asks: [`Pace::recheck_after`], or longer, so that a
    /// recheck every interval stays within [`Pace::asks_per_hour`].
    pub fn interval(&self, asks: usize) -> Duration {
        let budget = Duration::from_secs(3600).mul_f64(asks as f64 / f64::from(self.asks_per_hour.max(1)));
        self.recheck_after.max(budget)
    }
}

#[cfg(feature = "testing")]
thread_local! {
    static PACE: std::cell::Cell<Pace> = const { std::cell::Cell::new(Pace::PRODUCTION) };
}

/// Sets the pace of the streams this thread opens from now on: a test and the Kitchen it serves
/// share its thread. It exists only with the `testing` feature.
#[cfg(feature = "testing")]
pub fn set_pace(pace: Pace) {
    PACE.set(pace);
}

#[cfg(feature = "testing")]
fn pace() -> Pace {
    PACE.get()
}

#[cfg(not(feature = "testing"))]
fn pace() -> Pace {
    Pace::PRODUCTION
}

/// Why a stream ended. The page reloads for each but [`Ending::Reauth`], for which it opens a
/// new connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Ending {
    /// The session is gone or no longer the person's: signed out, cut off, expired.
    SignedOut,
    /// The session holds no GitHub token that a page of this view needs: the page goes through
    /// GitHub again.
    #[serde(rename = "github")]
    GitHub,
    /// GitHub says the person left the organization, or refused their own token.
    Membership,
    /// The connection lasted [`Pace::lifetime`]. A new one passes the auth middleware again, and
    /// its response renews the session cookie, which a long response never does.
    Reauth,
    /// A refusal came in and the frame that applies it could not be built: the page reloads,
    /// which decides again, rather than show what the refusal took away.
    Error,
}

/// GitHub's newest answer for one repository, by the number of the ask that brought it.
#[derive(Default)]
struct RepositoryAnswer {
    answered: u64,
    /// The access, and when GitHub gave it. An ask that failed or did not end in time leaves it.
    access: Option<(RepositoryAccess, Instant)>,
    /// When GitHub gave it by the Kitchen's clock, which a stored refusal's time is on.
    answered_at: Option<Timestamp>,
}

/// What the asks of a stream brought back. The asks write it from their own tasks; the stream
/// reads it before every frame.
#[derive(Default)]
struct Answers {
    repositories: HashMap<String, RepositoryAnswer>,
    /// The number of the newest membership answer, and when it last said yes.
    member_answered: u64,
    member_at: Option<Instant>,
    /// The membership could not be confirmed: no T3 part until a yes.
    unconfirmed: bool,
    left: bool,
    /// The newest recheck, how many of its asks are still out, and when the last one settled.
    round: u64,
    pending: usize,
    settled_at: Option<Timestamp>,
    /// Counts every answer applied, so the stream knows a frame was built with older ones.
    changes: u64,
    /// `changes` when the newest refusal was applied.
    refused_at: u64,
}

/// One live answer of GitHub for one person and repository: when, by the stream's clock and by
/// the Kitchen's, which a stored refusal's time is on.
#[derive(Debug, Clone, Copy)]
struct Live {
    access: RepositoryAccess,
    at: Instant,
    answered_at: Timestamp,
}

/// An ask of GitHub for one person and repository that all of that person's streams in this
/// process share for one recheck interval (#567): in memory only, never stored. `None` when it
/// failed or did not end in time.
type SharedAsk = Shared<BoxFuture<'static, Option<Live>>>;

/// The asks under way or answered, by person and [`visibility::answer_key`], each with when it
/// began.
static ASKS: LazyLock<Mutex<HashMap<AskKey, (Instant, SharedAsk)>>> = LazyLock::new(Mutex::default);

/// A person's ask about one repository: whose Kitchen, the person, and [`visibility::answer_key`].
type AskKey = (Scope, u64, String);

/// Until when GitHub's rate limit stops each person's streams from asking.
static PAUSED: LazyLock<Mutex<HashMap<(Scope, u64), Instant>>> = LazyLock::new(Mutex::default);

fn paused(user_id: u64) -> bool {
    let paused = PAUSED.lock().unwrap_or_else(PoisonError::into_inner);
    paused
        .get(&(scope(), user_id))
        .is_some_and(|until| *until > Instant::now())
}

/// The person's ask about `repository` that began less than `interval` ago, or a new one. It
/// asks with `token`, or theirs from the MCP tools, as `pull_status` does, and stores a refusal,
/// never an allow: a refusal hides the repository's Boxes everywhere at once, while an allow is
/// the stream's own, and no stored answer stands in for a launcher's own ask (`pull_status::of`).
/// A rate limit pauses the person's asks until GitHub's reset.
fn shared_ask(
    user: &User,
    token: Option<Token>,
    repository: &Repository,
    interval: Duration,
    limit: Duration,
) -> SharedAsk {
    let scope = scope();
    let key = (scope, user.id, visibility::answer_key(repository));
    let mut asks = ASKS.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    if let Some((began, ask)) = asks.get(&key)
        && now.duration_since(*began) < interval
    {
        return ask.clone();
    }
    asks.retain(|_, (began, _)| now.duration_since(*began) < interval.max(Duration::from_secs(600)));
    let (user, repository) = (user.clone(), repository.clone());
    let ask = async move {
        let asked: Result<laravel::Result<RepositoryAccess>, _> = tokio::time::timeout(limit, async {
            let token = match token {
                Some(token) => token,
                None => GitHubSource::Mcp.token(&user).await?,
            };
            let access = github::repository_access(&token, &repository).await?;
            if access < RepositoryAccess::Read {
                visibility::store(user.id, &repository, access).await?;
            }
            Ok(access)
        })
        .await;
        match asked {
            Ok(Ok(access)) => Some(Live {
                access,
                at: Instant::now(),
                answered_at: Timestamp::from(laravel::now()),
            }),
            Ok(Err(error)) => {
                if let Some(limited) = error.downcast_ref::<RateLimited>() {
                    let wait = limited.seconds_left().unwrap_or(60).max(1);
                    let until = Instant::now() + Duration::from_secs(u64::try_from(wait).unwrap_or(60));
                    PAUSED
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert((scope, user.id), until);
                }
                tracing::info!(%repository, %error, "an open Dashboard could not ask about a repository");
                None
            }
            Err(_) => None,
        }
    }
    .boxed()
    .shared();
    asks.insert(key, (now, ask.clone()));
    ask
}

impl Answers {
    fn repository(&mut self, key: &str, number: u64, answer: Option<Live>) {
        let repository = self.repositories.entry(key.to_owned()).or_default();
        if number <= repository.answered {
            return;
        }
        repository.answered = number;
        if let Some(live) = answer {
            repository.access = Some((live.access, live.at));
            repository.answered_at = Some(live.answered_at);
            self.changes += 1;
            if live.access < RepositoryAccess::Read {
                self.refused_at = self.changes;
            }
        }
    }

    fn membership(&mut self, number: u64, reach: Reach) {
        if number <= self.member_answered {
            return;
        }
        self.member_answered = number;
        match reach {
            Reach::Yes => {
                self.member_at = Some(Instant::now());
                self.unconfirmed = false;
            }
            Reach::No(_) => self.left = true,
            Reach::Unconfirmed => self.unconfirmed = true,
            Reach::Unknown => return,
        }
        self.changes += 1;
        if self.unconfirmed {
            self.refused_at = self.changes;
        }
    }

    fn settled(&mut self, round: u64) {
        if round != self.round {
            return;
        }
        self.pending = self.pending.saturating_sub(1);
        if self.pending == 0 {
            self.settled_at = Some(Timestamp::now());
            self.changes += 1;
        }
    }
}

/// The session a stream was opened with.
#[derive(Clone)]
struct Opened {
    id: String,
    user_id: u64,
    /// The session's GitHub token at the open, for a driver whose sessions the stream cannot read
    /// again.
    token: Option<Token>,
}

/// The stream's state between two events.
struct Watch {
    context: Context,
    opened: Opened,
    opened_at: Instant,
    view: View,
    herdr: bool,
    pace: Pace,
    answers: Arc<Mutex<Answers>>,
    /// The person and the session's token as the newest recheck read them.
    user: Option<User>,
    token: Option<Token>,
    asked: u64,
    next_ask: Instant,
    next_frame: Instant,
    next_ping: Instant,
    /// `Answers::changes` when the last frame was built, and the first moment an answer it used
    /// stops counting.
    built: Option<(u64, Instant)>,
    samples: Samples,
    sent: Option<Sent>,
    /// When the access of the newest frame that was built and is on the page was decided: what a
    /// ping says.
    sent_authorized_at: Option<Timestamp>,
    /// How long the current recheck lasts ([`Pace::interval`]).
    interval: Duration,
    /// The others' Boxes and archives the last frame showed. While GitHub does not answer about a
    /// repository, only these stay (for [`Pace::github_tolerance`]); a new one needs a live answer.
    authorized: Authorized,
    ended: bool,
}

/// Rows of others' a frame showed, by record id.
#[derive(Default)]
struct Authorized {
    boxes: HashSet<u64>,
    archives: HashSet<u64>,
}

/// What the page holds: each card's and panel's `v`, and the order.
struct Sent {
    cards: HashMap<String, String>,
    order: Vec<String>,
    panels: BTreeMap<&'static str, Value>,
}

/// Opens the stream for the signed-in person's Dashboard in the view of `?view=`.
pub async fn show(
    auth: Auth<User>,
    session: Session,
    herdr: Section<Herdr>,
    Query(query): Query<DashboardQuery>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Sign in first.\n").into_response());
    };
    let context = Context::current().ok_or_else(|| laravel::Error::msg("a stream needs its request"))?;
    let pace = pace();
    let now = Instant::now();
    let watch = Watch {
        context,
        opened: Opened {
            id: session.id(),
            user_id: user.id,
            token: github::token(&session, &user).ok(),
        },
        opened_at: now,
        view: query.view.as_deref().map_or(View::Active, |word| View::of(Some(word))),
        herdr: herdr.links,
        pace,
        answers: Arc::default(),
        user: None,
        token: None,
        asked: 0,
        next_ask: now,
        next_frame: now,
        next_ping: now + pace.ping_every,
        built: None,
        samples: Samples::default(),
        sent: None,
        sent_authorized_at: None,
        interval: pace.recheck_after,
        authorized: Authorized::default(),
        ended: false,
    };
    // The response owns the stream: when the browser goes, or the server stops, it is dropped
    // with whatever step it was waiting in.
    let events = stream::unfold(watch, |mut watch| async move {
        let context = watch.context.clone();
        let event = context.scope(watch.next()).await?;
        Some((event, watch))
    });

    Ok(EventStream::new(events).without_end_event().into_response())
}

impl Watch {
    /// The next event to send, or `None` once the stream ended.
    async fn next(&mut self) -> Option<Event> {
        loop {
            if self.ended {
                return None;
            }
            if self.opened_at.elapsed() >= self.pace.lifetime {
                return Some(self.end(Ending::Reauth));
            }
            if Instant::now() >= self.next_ask {
                match self.recheck().await {
                    Ok(Some(ending)) => return Some(self.end(ending)),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error, "an open Dashboard could not ask again what its person sees"),
                }
            }
            let (left, settled, changes) = {
                let answers = self.lock();
                (answers.left, answers.settled_at.is_some(), answers.changes)
            };
            if left {
                return Some(self.end(Ending::Membership));
            }
            // A frame is built at its time, and at once when an answer came in or one it used
            // stopped counting, so nothing is sent with what no longer holds: a ping neither.
            let outdated = self
                .built
                .is_none_or(|(built, until)| built != changes || Instant::now() >= until);
            if settled && (outdated || Instant::now() >= self.next_frame) {
                self.next_frame = Instant::now() + self.pace.frame_every;
                match self.compare().await {
                    Ok(Some(event)) => return Some(event),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, "a Dashboard frame was not built");
                        // A refusal the page does not have yet must not wait for a frame that
                        // cannot be built.
                        let refused_at = self.lock().refused_at;
                        if refused_at > 0 && self.built.is_none_or(|(built, _)| built < refused_at) {
                            return Some(self.end(Ending::Error));
                        }
                    }
                }
            }
            if self.sent.is_some() && Instant::now() >= self.next_ping {
                self.next_ping = Instant::now() + self.pace.ping_every;
                let authorized_at = self.sent_authorized_at;
                return Some(Event::new(
                    "ping",
                    Json(json!({ "version": cards::version(), "authorized_at": authorized_at })),
                ));
            }
            let wake = match (settled, self.built) {
                (true, Some((_, until))) => self.next_frame.min(self.next_ask).min(self.next_ping).min(until),
                // The first asks are out: their answers come soon.
                _ => Instant::now() + Duration::from_millis(20),
            };
            tokio::time::sleep_until(wake).await;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Answers> {
        self.answers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&mut self, ending: Ending) -> Event {
        self.ended = true;
        Event::new("end", Json(json!({ "reason": ending })))
    }

    /// Reads the session again and starts the asks of the next recheck, each a task of its own
    /// with its own deadline and number: one per repository the view needs an answer for, and the
    /// membership. A late answer never replaces a newer one, and an ask that hangs holds up no
    /// other.
    async fn recheck(&mut self) -> laravel::Result<Option<Ending>> {
        self.next_ask = Instant::now() + self.interval;
        let Some(token) = session_now(&self.opened).await? else {
            return Ok(Some(Ending::SignedOut));
        };
        let Some(user) = User::find(self.opened.user_id).await? else {
            return Ok(Some(Ending::SignedOut));
        };
        let Repositories {
            own,
            others,
            needs_token,
        } = repositories(&user, self.view).await?;
        if token.is_none() && needs_token {
            return Ok(Some(Ending::GitHub));
        }
        // Others' numbers are counted again behind the stream as behind a page.
        others_counts::with(token.clone(), &user).await?;

        let mut asks: Vec<Repository> = own.into_iter().chain(others).collect();
        asks.sort_by_key(visibility::answer_key);
        asks.dedup_by_key(|repository| visibility::answer_key(repository));
        // A person's streams share each live answer for one interval, which stretches so that
        // they ask GitHub at most `asks_per_hour` times an hour together.
        self.interval = self.pace.interval(asks.len() + 1);
        self.next_ask = Instant::now() + self.interval;
        // While GitHub's rate limit holds, nothing is asked: the answers age, and what they
        // allowed closes at the tolerance.
        let paused = paused(user.id);
        let round = {
            let mut answers = self.lock();
            answers.round += 1;
            answers.pending = if paused { 0 } else { asks.len() + 1 };
            if paused {
                answers.settled_at.get_or_insert_with(Timestamp::now);
            }
            answers.round
        };
        if paused {
            self.user = Some(user);
            self.token = token;
            return Ok(None);
        }
        for repository in asks {
            self.asked += 1;
            let (number, answers, limit) = (self.asked, self.answers.clone(), self.pace.ask_limit);
            let ask = shared_ask(&user, token.clone(), &repository, self.interval, limit);
            laravel::task::spawn(async move {
                let answer = tokio::time::timeout(limit, ask).await.ok().flatten();
                let mut answers = answers.lock().unwrap_or_else(PoisonError::into_inner);
                answers.repository(&visibility::answer_key(&repository), number, answer);
                answers.settled(round);
            });
        }
        self.asked += 1;
        let (number, answers, member, held, limit) = (
            self.asked,
            self.answers.clone(),
            user.clone(),
            token.clone(),
            self.pace.ask_limit,
        );
        laravel::task::spawn(async move {
            let reach = tokio::time::timeout(limit, reach::membership(&member, TokenFrom::Held(held.as_ref())))
                .await
                .unwrap_or(Reach::Unknown);
            let mut answers = answers.lock().unwrap_or_else(PoisonError::into_inner);
            answers.membership(number, reach);
            answers.settled(round);
        });
        self.user = Some(user);
        self.token = token;

        Ok(None)
    }

    /// Builds the frame with the answers that count now and returns the event that brings the
    /// page up to it, if any.
    async fn compare(&mut self) -> laravel::Result<Option<Event>> {
        let Some(user) = self.user.clone() else {
            return Ok(None);
        };
        loop {
            let now = Instant::now();
            let tolerance = self.pace.github_tolerance;
            let (changes, counted, live, allowed, until, t3, authorized_at) = {
                let answers = self.lock();
                let counts = |at: Instant| now.duration_since(at) <= tolerance;
                let counted: HashMap<String, RepositoryAccess> = answers
                    .repositories
                    .iter()
                    .filter_map(|(key, repository)| {
                        let (access, at) = repository.access?;
                        counts(at).then(|| (key.clone(), access))
                    })
                    .collect();
                // The launcher's own cards show GitHub's cached fields while this stream's own ask
                // allowed the repository, until the next recheck may have answered again.
                let allow_for = self.interval + self.pace.ask_limit;
                // The repositories with an answer from this recheck or the last: the others an
                // older answer counts for are those already on the page.
                let live: HashSet<String> = answers
                    .repositories
                    .iter()
                    .filter(|(_, repository)| {
                        repository
                            .access
                            .is_some_and(|(_, at)| now.duration_since(at) < allow_for)
                    })
                    .map(|(key, _)| key.clone())
                    .collect();
                let allowed: HashMap<String, Timestamp> = answers
                    .repositories
                    .iter()
                    .filter_map(|(key, repository)| {
                        let (access, at) = repository.access?;
                        (access >= RepositoryAccess::Read && now.duration_since(at) < allow_for)
                            .then_some((key.clone(), repository.answered_at?))
                    })
                    .collect();
                let member = answers.member_at.filter(|at| counts(*at));
                let t3 = match member {
                    Some(_) if !answers.unconfirmed => T3Allowed::Yes,
                    _ => T3Allowed::No,
                };
                // The first moment an answer this frame uses stops counting.
                let until = answers
                    .repositories
                    .values()
                    .filter_map(|repository| repository.access.map(|(_, at)| at + tolerance))
                    .chain(
                        answers
                            .repositories
                            .values()
                            .filter_map(|repository| match repository.access {
                                Some((access, at)) if access >= RepositoryAccess::Read => Some(at + allow_for),
                                _ => None,
                            }),
                    )
                    .chain(member.map(|at| at + tolerance))
                    .filter(|until| *until > now)
                    .min()
                    .unwrap_or(now + tolerance);
                (answers.changes, counted, live, allowed, until, t3, answers.settled_at)
            };
            let others = match self.token {
                Some(_) => others_counts::kept(&user).await?,
                None => Others::NoToken,
            };
            let mut viewer = Viewer::answered(self.token.clone(), &user, counted);
            let mut decision = cards::decide(&mut viewer, self.view, t3, others).await?;
            let authorized = self.authorized.keep(&mut decision, &live);
            let mut frame = cards::frame(
                &user,
                &decision,
                self.herdr,
                Statuses::Kept { allowed },
                &mut self.samples,
            )
            .await?;
            // Sent only when no answer came in meanwhile and none it used stopped counting.
            if self.lock().changes != changes || Instant::now() >= until {
                continue;
            }
            self.built = Some((changes, until));
            if let Some(at) = authorized_at {
                frame.authorized_at = at;
            }
            self.authorized = authorized;
            self.sent_authorized_at = Some(frame.authorized_at);
            return self.event(frame);
        }
    }

    fn event(&mut self, frame: Frame) -> laravel::Result<Option<Event>> {
        let panels = frame.panels.parts()?;
        let cards: HashMap<String, String> = frame
            .cards
            .iter()
            .map(|card| (card.machine().to_owned(), card.v.clone()))
            .collect();
        let Some(sent) = &self.sent else {
            self.sent = Some(Sent {
                cards,
                order: frame.order.clone(),
                panels,
            });
            self.next_ping = Instant::now() + self.pace.ping_every;
            return Ok(Some(Event::new("frame", Json(frame))));
        };

        let changed: Vec<&cards::Card> = frame
            .cards
            .iter()
            .filter(|card| sent.cards.get(card.machine()) != Some(&card.v))
            .collect();
        let order = (sent.order != frame.order).then_some(&frame.order);
        let changed_panels: Map<String, Value> = panels
            .iter()
            .filter(|(name, value)| sent.panels.get(*name) != Some(value))
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect();
        if changed.is_empty() && order.is_none() && changed_panels.is_empty() {
            return Ok(None);
        }
        let update = json!({
            "now": frame.now,
            "authorized_at": frame.authorized_at,
            "cards": changed,
            "order": order,
            "panels": changed_panels,
        });
        self.sent = Some(Sent {
            cards,
            order: frame.order,
            panels,
        });
        self.next_ping = Instant::now() + self.pace.ping_every;

        Ok(Some(Event::new("update", Json(update))))
    }
}

impl Authorized {
    /// Leaves out of `decision` each row of others' whose repository has no live answer (`live`,
    /// by [`visibility::answer_key`]) and that the page does not hold yet, as a page would while
    /// GitHub does not answer, and returns the rows it shows.
    fn keep(&self, decision: &mut cards::Decision, live: &HashSet<String>) -> Authorized {
        let counts = |repository: Option<&String>| repository.is_some_and(|key| live.contains(key));
        let mut hidden = false;
        decision.others.retain(|id, _| {
            let kept = self.boxes.contains(id) || counts(decision.others_repositories.get(id));
            hidden |= !kept;
            kept
        });
        decision.archives.retain(|(id, access)| {
            let kept = *access == Access::Launcher
                || self.archives.contains(id)
                || counts(decision.archive_repositories.get(id));
            hidden |= !kept;
            kept
        });
        if hidden {
            decision.github_error.get_or_insert(visibility::GITHUB_DID_NOT_ANSWER);
        }
        Authorized {
            boxes: decision.others.keys().copied().collect(),
            archives: decision.archives.iter().map(|(id, _)| *id).collect(),
        }
    }
}

/// The repositories a recheck asks about: those of the person's own Boxes, whose GitHub fields
/// follow the answer (`pull_status::kept`), and those of what others launched that the view
/// lists, by the audience rule a page uses: a Box or archive private to its launcher needs no
/// answer. `needs_token` is whether a page of this view would send the person through GitHub.
struct Repositories {
    own: Vec<Repository>,
    others: Vec<Repository>,
    needs_token: bool,
}

async fn repositories(user: &User, view: View) -> laravel::Result<Repositories> {
    let mut own = Vec::new();
    let mut others = Vec::new();
    for record in BoxRecord::query().get().await? {
        let repository = record.target()?.repository;
        match record.user_id == user.id {
            true => own.push(repository),
            false if view == View::Others && record.audience().admits_others() => others.push(repository),
            false => {}
        }
    }
    // `box_list::deleted` asks for a token when anyone else's archive exists, private or not.
    let mut needs_token = !others.is_empty();
    if view == View::Deleted {
        needs_token = archives::any_of_others(user).await?;
        for archive in archives::deleted().await? {
            // An archive whose repository is no name any more is shown to its launcher alone.
            if archive.user_id != user.id
                && archive.audience().admits_others()
                && let Ok(repository) = archive.repository()
            {
                others.push(repository);
            }
        }
    }

    Ok(Repositories {
        own,
        others,
        needs_token,
    })
}

/// The GitHub token the stored session holds now, `None` inside when it holds none, or `None`
/// when the session is gone or no longer the person's. Only the `database` driver, which a
/// deployed Kitchen runs, is read again; with another the session counts as it was at the open.
/// A session read again is marked active, as each poll the stream replaced marked it.
async fn session_now(opened: &Opened) -> laravel::Result<Option<Option<Token>>> {
    let config = laravel::config();
    let session = &config.session;
    if session.driver != Driver::Database {
        return Ok(Some(opened.token.clone()));
    }
    let now = Timestamp::now();
    let idle_since = now.checked_sub(*session.lifetime).unwrap_or(Timestamp::MIN);
    let payload: Option<String> = db::table(session.table.as_str())
        .select(["payload"])
        .filter(col("id").eq(opened.id.as_str()) & col("last_activity").ge(idle_since))
        .into_query()
        .scalar()
        .await?;
    let Some(payload) = payload else {
        return Ok(None);
    };
    let payload = if session.encrypt {
        laravel::crypt::decrypt_string(&payload)?
    } else {
        payload
    };
    let attributes: Map<String, Value> = serde_json::from_str(&payload).unwrap_or_default();
    let owner = attributes
        .get("_auth")
        .and_then(|auth| auth.get("web"))
        .and_then(|web| web.get("id"))
        .and_then(Value::as_u64);
    if owner != Some(opened.user_id) {
        return Ok(None);
    }
    db::table(session.table.as_str())
        .filter(col("id").eq(opened.id.as_str()))
        .update(values! { last_activity: now })
        .await?;
    let Some(user) = User::find(opened.user_id).await? else {
        return Ok(None);
    };

    Ok(Some(github::token_in(&attributes, &user).ok()))
}
