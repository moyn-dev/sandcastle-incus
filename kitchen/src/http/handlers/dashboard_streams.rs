//! The Dashboard's stream (#567): one server-sent event stream per tab, which sends the cards
//! and panels whose `v` changed. Nothing new is stored: every [`Pace::frame_every`] the stream
//! builds its viewer's frame from stored state (`actions::cards`) and compares it with what it
//! sent. It runs no `sc` and asks GitHub no data.
//!
//! A stream is a page that asks again. At open and every [`Pace::recheck_after`] it asks what a
//! request of the page asks, with the same functions: the stored session and the person, who
//! sees each Box of someone else, the archives and the counts, and the membership for the T3
//! part (`actions::reach`). Each ask is a task of its own with a deadline and a number, so a late
//! answer never replaces a newer one, and each frame is built with the newest decision right
//! before it is sent. While GitHub does not answer, the last decision holds for the terminal's
//! [`Pace::github_tolerance`] after the last live one, then the stream ends.
//!
//! Events: `frame` (complete, the first of every connection), `update` (changed cards, `order`
//! when it changed, changed panels), `ping {version}` and `end {reason}`, after which the page
//! reloads. A server that stops ends the stream without `end`, and the page reconnects.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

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

use crate::actions::box_list::View;
use crate::actions::cards::{self, Decision, Frame, Statuses, T3Allowed};
use crate::actions::github::{self, GitHubTokenNeeded};
use crate::actions::others_counts;
use crate::actions::reach::{self, Reach, TokenFrom};
use crate::actions::visibility::Viewer;
use crate::config::herdr::Herdr;
use crate::http::handlers::home::DashboardQuery;
use crate::models::User;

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
}

impl Pace {
    pub const PRODUCTION: Self = Self {
        frame_every: Duration::from_secs(1),
        recheck_after: Duration::from_secs(30),
        ask_limit: Duration::from_secs(10),
        github_tolerance: super::terminal_socket::GITHUB_TOLERANCE,
        ping_every: Duration::from_secs(15),
    };
}

#[cfg(feature = "testing")]
static PACE: Mutex<Pace> = Mutex::new(Pace::PRODUCTION);

/// Sets the pace of the streams that open from now on. It exists only with the `testing` feature.
#[cfg(feature = "testing")]
pub fn set_pace(pace: Pace) {
    *PACE.lock().unwrap_or_else(PoisonError::into_inner) = pace;
}

#[cfg(feature = "testing")]
fn pace() -> Pace {
    *PACE.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(not(feature = "testing"))]
fn pace() -> Pace {
    Pace::PRODUCTION
}

/// Why a stream ended, which the page reloads for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Ending {
    /// The session is gone or no longer the person's: signed out, cut off, expired.
    SignedOut,
    /// The session holds no GitHub token that a page of this view needs: the page goes through
    /// GitHub again.
    GitHub,
    /// GitHub could not be asked for longer than the tolerance.
    Unknown,
}

/// What one access ask found.
enum Asked {
    /// The decision, and the membership the T3 parts wait on.
    Decided(Box<Decision>, Reach),
    /// The ask did not end in time, or failed: the last decision holds.
    Unknown,
    End(Ending),
}

/// The newest answer of the asks, by number.
#[derive(Default)]
struct Answers {
    newest: Option<(u64, Asked)>,
}

impl Answers {
    fn offer(&mut self, number: u64, asked: Asked) {
        if self.newest.as_ref().is_none_or(|(newest, _)| *newest < number) {
            self.newest = Some((number, asked));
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
    view: View,
    herdr: bool,
    pace: Pace,
    answers: Arc<Mutex<Answers>>,
    asked: u64,
    applied: u64,
    decision: Option<Decision>,
    /// When an ask last decided, and when the membership last said yes: each holds for the
    /// tolerance while GitHub does not answer.
    decided_at: Instant,
    member_at: Option<Instant>,
    next_ask: Instant,
    next_frame: Instant,
    next_ping: Instant,
    sent: Option<Sent>,
    ended: bool,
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
        view: query.view.as_deref().map_or(View::Active, |word| View::of(Some(word))),
        herdr: herdr.links,
        pace,
        answers: Arc::default(),
        asked: 0,
        applied: 0,
        decision: None,
        decided_at: now,
        member_at: None,
        next_ask: now,
        next_frame: now,
        next_ping: now + pace.ping_every,
        sent: None,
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
            if Instant::now() >= self.next_ask {
                self.ask();
            }
            if let Some(ending) = self.apply() {
                return Some(self.end(ending));
            }
            if self.decided_at.elapsed() > self.pace.github_tolerance {
                return Some(self.end(Ending::Unknown));
            }
            let now = Instant::now();
            if self.decision.is_some() && now >= self.next_frame {
                self.next_frame = now + self.pace.frame_every;
                match self.compare().await {
                    Ok(Some(event)) => return Some(event),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error, "a Dashboard frame was not built"),
                }
            }
            if self.sent.is_some() && Instant::now() >= self.next_ping {
                self.next_ping = Instant::now() + self.pace.ping_every;
                return Some(Event::new("ping", Json(json!({ "version": cards::version() }))));
            }
            let wake = if self.decision.is_some() {
                self.next_frame.min(self.next_ask).min(self.next_ping)
            } else {
                // The first ask is out: its answer comes soon.
                Instant::now() + Duration::from_millis(20)
            };
            tokio::time::sleep_until(wake).await;
        }
    }

    fn end(&mut self, ending: Ending) -> Event {
        self.ended = true;
        Event::new("end", Json(json!({ "reason": ending })))
    }

    /// Starts the next access ask as a task of its own, with a deadline and the next number.
    fn ask(&mut self) {
        self.asked += 1;
        self.next_ask = Instant::now() + self.pace.recheck_after;
        let (number, answers, opened, view, limit) = (
            self.asked,
            self.answers.clone(),
            self.opened.clone(),
            self.view,
            self.pace.ask_limit,
        );
        laravel::task::spawn(async move {
            let asked = match tokio::time::timeout(limit, decide(&opened, view)).await {
                Ok(Ok(asked)) => asked,
                Ok(Err(error)) => {
                    tracing::info!(%error, "an open Dashboard could not ask again what its person sees");
                    Asked::Unknown
                }
                Err(_) => Asked::Unknown,
            };
            answers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .offer(number, asked);
        });
    }

    /// Takes the newest answer that is newer than the one applied.
    fn apply(&mut self) -> Option<Ending> {
        let applied = self.applied;
        let (number, asked) = self
            .answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .newest
            .take_if(|(number, _)| *number > applied)?;
        self.applied = number;
        match asked {
            Asked::Decided(mut decision, membership) => {
                let now = Instant::now();
                decision.t3 = match membership {
                    Reach::Yes => {
                        self.member_at = Some(now);
                        T3Allowed::Yes
                    }
                    Reach::Unknown
                        if self
                            .member_at
                            .is_some_and(|at| now.duration_since(at) <= self.pace.github_tolerance) =>
                    {
                        T3Allowed::Yes
                    }
                    Reach::Unknown | Reach::No(_) | Reach::Unconfirmed => T3Allowed::No,
                };
                self.decision = Some(*decision);
                self.decided_at = now;
            }
            // Nothing to hold before the first decision: asked again soon.
            Asked::Unknown if self.decision.is_none() => {
                self.next_ask = self.next_ask.min(Instant::now() + self.pace.frame_every * 2);
            }
            Asked::Unknown => {}
            Asked::End(ending) => return Some(ending),
        }
        None
    }

    /// Whether a newer answer came in than the one the frame was built with.
    fn superseded(&self) -> bool {
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        answers
            .newest
            .as_ref()
            .is_some_and(|(number, _)| *number > self.applied)
    }

    /// Builds the frame and returns the event that brings the page up to it, if any.
    async fn compare(&mut self) -> laravel::Result<Option<Event>> {
        let Some(user) = User::find(self.opened.user_id).await? else {
            return Ok(Some(self.end(Ending::SignedOut)));
        };
        let frame = loop {
            let Some(decision) = &self.decision else {
                return Ok(None);
            };
            let frame = cards::frame(&user, decision, self.herdr, Statuses::Kept).await?;
            // A frame is sent only with the newest decision: one that came in meanwhile is
            // applied and the frame built again.
            if !self.superseded() {
                break frame;
            }
            if let Some(ending) = self.apply() {
                return Ok(Some(self.end(ending)));
            }
        };

        self.event(frame)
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

/// What a request of the page would decide now, asked with what the stored session holds.
async fn decide(opened: &Opened, view: View) -> laravel::Result<Asked> {
    let Some(token) = session_now(opened).await? else {
        return Ok(Asked::End(Ending::SignedOut));
    };
    let Some(user) = User::find(opened.user_id).await? else {
        return Ok(Asked::End(Ending::SignedOut));
    };
    let membership = reach::membership(&user, TokenFrom::Held(token.as_ref())).await;
    let others = others_counts::with(token.clone(), &user).await?;
    let mut viewer = Viewer::held(token, &user);
    // The T3 part follows the membership, which the stream holds through GitHub's silence.
    match cards::decide(&mut viewer, view, T3Allowed::No, others).await {
        Ok(decision) => Ok(Asked::Decided(Box::new(decision), membership)),
        Err(error) if error.is::<GitHubTokenNeeded>() => Ok(Asked::End(Ending::GitHub)),
        Err(error) => Err(error),
    }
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
