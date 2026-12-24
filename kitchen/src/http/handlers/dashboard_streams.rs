//! The Dashboard's stream (#567): one server-sent event stream per tab, which sends the cards
//! and panels whose `v` changed. Nothing new is stored: every [`Pace::frame_every`] the stream
//! builds its viewer's frame from stored state (`actions::cards`) and compares it with what it
//! sent. It runs no `sc`, and its cards carry nothing GitHub says about a Box: no pull request
//! status and no `changes`. Each card asks `/boxes/{machine}/status` for those, as before.
//!
//! The stream serves the person's own views, `active` and `mine`, alone: Others' Boxes and the
//! Deleted view load and refresh with the page, with its access checks, and a stream sends
//! nothing of others, neither rows nor counts. Live Others and Deleted are a follow-up.
//!
//! At open and every [`Pace::recheck_after`] the stream reads the stored session and the person
//! again and asks GitHub about the membership for the T3 part (`actions::reach`), a task of its
//! own with its own deadline and number, so a late answer never replaces a newer one. Its yes
//! counts for the terminal's [`Pace::github_tolerance`], then the T3 part is hidden; a membership
//! that cannot be confirmed hides it at once, and a departure from the organization or a session
//! that is gone ends the stream.
//!
//! Events: `frame` (complete, the first of every connection), `update` (changed cards, `order`
//! when it changed, changed panels, and `reads`: the new times of the two T3 reads, `{t3,
//! threads}`, of each card that did not change otherwise), `ping {version, authorized_at}`
//! after 15 seconds without another event, and `end {reason}`, after which the page reloads,
//! or for `reauth` opens a new connection. Each frame, update and ping
//! carries `authorized_at`, when the newest recheck settled, which the page holds the T3 parts
//! for at most 45 seconds after. A connection lasts [`Pace::lifetime`] at most, so the session is
//! checked by the auth middleware and its cookie renewed at least that often, whatever the
//! session driver. A server that stops ends the stream without `end`, and the page reconnects.
//!
//! A browser that takes gzip, in any of its `Accept-Encoding` fields, gets the stream gzipped, one
//! compressor per connection flushed after each event ([`gzip_events`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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
use crate::actions::cards::{self, Frame, Origin, Samples, T3Allowed};
use crate::actions::github;
use crate::actions::others_counts::Others;
use crate::actions::reach::{self, Reach, TokenFrom};
use crate::actions::visibility::Viewer;
use crate::config::herdr::Herdr;
use crate::http::gzip_events;
use crate::http::handlers::home::DashboardQuery;
use crate::models::User;

/// The times of a stream, as it reads them when it opens.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// How often a frame is built and compared.
    pub frame_every: Duration,
    /// How long after one recheck the next one starts: the fastest of the polls it replaced.
    pub recheck_after: Duration,
    /// How long the membership's ask may take.
    pub ask_limit: Duration,
    /// How long the membership's last yes holds while GitHub does not answer: the web terminal's.
    pub github_tolerance: Duration,
    pub ping_every: Duration,
    /// How long one connection lasts before it ends with `end {reason:"reauth"}`.
    pub lifetime: Duration,
}

impl Pace {
    pub const PRODUCTION: Self = Self {
        frame_every: Duration::from_secs(1),
        recheck_after: Duration::from_secs(30),
        ask_limit: Duration::from_secs(10),
        github_tolerance: super::terminal_socket::GITHUB_TOLERANCE,
        ping_every: Duration::from_secs(15),
        lifetime: Duration::from_secs(15 * 60),
    };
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
    /// GitHub says the person left the organization, or refused their own token.
    Membership,
    /// The connection lasted [`Pace::lifetime`]. A new one passes the auth middleware again, and
    /// its response renews the session cookie, which a long response never does.
    Reauth,
    /// The membership could not be confirmed and the frame that hides the T3 part could not be
    /// built: the page reloads, which decides again, rather than show the T3 part.
    Error,
}

/// What the membership's asks of a stream brought back. The asks write it from their own tasks;
/// the stream reads it before every frame.
#[derive(Default)]
struct Answers {
    /// The number of the newest membership answer, and when it last said yes.
    member_answered: u64,
    member_at: Option<Instant>,
    /// The membership could not be confirmed: no T3 part until a yes.
    unconfirmed: bool,
    left: bool,
    /// The newest recheck, whether its ask is still out, and when the last one settled.
    round: u64,
    pending: bool,
    settled_at: Option<Timestamp>,
    /// Counts every answer applied, so the stream knows a frame was built with older ones.
    changes: u64,
    /// `changes` when the membership was last found unconfirmed, which takes the T3 part away.
    refused_at: u64,
}

impl Answers {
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
            Reach::No(_) => {
                self.left = true;
                self.member_at = None;
            }
            Reach::Unconfirmed => self.unconfirmed = true,
            Reach::Unknown => return,
        }
        self.changes += 1;
        if self.unconfirmed {
            self.refused_at = self.changes;
        }
    }

    /// What the T3 part may show by the answers now, and until when: `None` once GitHub said the
    /// person left, after which nothing more is sent.
    fn t3(&self, now: Instant, tolerance: Duration) -> Option<(T3Allowed, Instant)> {
        if self.left {
            return None;
        }
        let member = self.member_at.filter(|at| now.duration_since(*at) <= tolerance);
        let t3 = match member {
            Some(_) if !self.unconfirmed => T3Allowed::Yes,
            _ => T3Allowed::No,
        };
        // The moment the membership's yes this frame uses stops counting.
        Some((t3, member.map_or(now + tolerance, |at| at + tolerance)))
    }

    fn settled(&mut self, round: u64) {
        if round != self.round || !self.pending {
            return;
        }
        self.pending = false;
        self.settled_at = Some(Timestamp::now());
        self.changes += 1;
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
    /// The person as the newest recheck read them.
    user: Option<User>,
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
    ended: bool,
}

/// What the page holds: each card's `v` and the times of its T3 reads, each panel, and the
/// order.
struct Sent {
    cards: HashMap<String, (String, cards::Reads)>,
    order: Vec<String>,
    panels: BTreeMap<&'static str, Value>,
}

/// Opens the stream for the signed-in person's Dashboard in the view of `?view=`: one of their
/// own views. Others' Boxes and the Deleted view have none.
pub async fn show(
    auth: Auth<User>,
    session: Session,
    herdr: Section<Herdr>,
    Query(query): Query<DashboardQuery>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        return Ok((StatusCode::UNAUTHORIZED, "Sign in first.\n").into_response());
    };
    let view = query.view.as_deref().map_or(View::Active, |word| View::of(Some(word)));
    if !matches!(view, View::Active | View::Mine) {
        return Ok((StatusCode::NOT_FOUND, "Only your own Boxes have a stream.\n").into_response());
    }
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
        view,
        herdr: herdr.links,
        pace,
        answers: Arc::default(),
        user: None,
        asked: 0,
        next_ask: now,
        next_frame: now,
        next_ping: now + pace.ping_every,
        built: None,
        samples: Samples::default(),
        sent: None,
        sent_authorized_at: None,
        ended: false,
    };
    // The response owns the stream: when the browser goes, or the server stops, it is dropped
    // with whatever step it was waiting in.
    let events = stream::unfold(watch, |mut watch| async move {
        let context = watch.context.clone();
        let event = context.scope(watch.next()).await?;
        Some((event, watch))
    });

    let gzip = gzip_events::accepts_gzip(request.headers());
    Ok(gzip_events::encode(
        EventStream::new(events).without_end_event().into_response(),
        gzip,
    ))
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
                        // A lost T3 part the page does not have yet must not wait for a frame that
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

    /// Reads the session and the person again and starts the membership's ask, a task of its own
    /// with its own deadline and number, so a late answer never replaces a newer one. The stream
    /// asks GitHub nothing else: the cards' GitHub fields come from `/boxes/{machine}/status`.
    async fn recheck(&mut self) -> laravel::Result<Option<Ending>> {
        self.next_ask = Instant::now() + self.pace.recheck_after;
        let Some(token) = session_now(&self.opened).await? else {
            return Ok(Some(Ending::SignedOut));
        };
        let Some(user) = User::find(self.opened.user_id).await? else {
            return Ok(Some(Ending::SignedOut));
        };
        let round = {
            let mut answers = self.lock();
            answers.round += 1;
            answers.pending = true;
            answers.round
        };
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
            // Every build, a retry too, reads the membership's answer again: after a departure
            // nothing more is sent but the end.
            let decided = {
                let answers = self.lock();
                answers
                    .t3(now, tolerance)
                    .map(|(t3, until)| (answers.changes, until, t3, answers.settled_at))
            };
            let Some((changes, until, t3, authorized_at)) = decided else {
                return Ok(Some(self.end(Ending::Membership)));
            };
            // The stream sends nothing of others: the page keeps their numbers from its load.
            let mut viewer = Viewer::held(None, &user);
            let decision = cards::decide(&mut viewer, self.view, t3, Others::NoToken).await?;
            let mut frame = cards::frame(&user, &decision, self.herdr, Origin::Stream, &mut self.samples).await?;
            // Sent only when no answer came in meanwhile and the one it used still counts; otherwise
            // built again from the answers as they are now.
            if self.lock().changes != changes || Instant::now() >= until {
                continue;
            }
            self.built = Some((changes, until));
            if let Some(at) = authorized_at {
                frame.authorized_at = at;
            }
            self.sent_authorized_at = Some(frame.authorized_at);
            return self.event(frame);
        }
    }

    fn event(&mut self, frame: Frame) -> laravel::Result<Option<Event>> {
        let panels = frame.panels.parts()?;
        let cards: HashMap<String, (String, cards::Reads)> = frame
            .cards
            .iter()
            .map(|card| (card.machine().to_owned(), (card.v.clone(), card.reads)))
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
            .filter(|card| sent.cards.get(card.machine()).map(|(v, _)| v) != Some(&card.v))
            .collect();
        // A card that did not change but was read again: its two read times alone, so the page
        // ages its T3 part from the new read and dates each part by its own.
        let reads: Map<String, Value> = frame
            .cards
            .iter()
            .filter_map(|card| {
                let (v, reads) = sent.cards.get(card.machine())?;
                (*v == card.v && *reads != card.reads).then(|| (card.machine().to_owned(), json!(card.reads)))
            })
            .collect();
        let order = (sent.order != frame.order).then_some(&frame.order);
        let changed_panels: Map<String, Value> = panels
            .iter()
            .filter(|(name, value)| sent.panels.get(*name) != Some(value))
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect();
        if changed.is_empty() && reads.is_empty() && order.is_none() && changed_panels.is_empty() {
            return Ok(None);
        }
        let update = json!({
            "now": frame.now,
            "authorized_at": frame.authorized_at,
            "cards": changed,
            "reads": reads,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::reach::Lost;

    const TOLERANCE: Duration = Duration::from_secs(300);

    /// A departure that comes in after a yes leaves no T3 part to send: the stream ends.
    #[test]
    fn a_departure_after_a_yes_leaves_nothing_to_send() {
        let mut answers = Answers::default();
        answers.membership(1, Reach::Yes);
        assert!(matches!(
            answers.t3(Instant::now(), TOLERANCE),
            Some((T3Allowed::Yes, _))
        ));

        answers.membership(2, Reach::No(Lost::Membership));
        assert!(answers.t3(Instant::now(), TOLERANCE).is_none());
        // A late yes of an older ask brings nothing back.
        answers.membership(1, Reach::Yes);
        assert!(answers.t3(Instant::now(), TOLERANCE).is_none());
    }

    /// A membership that cannot be confirmed hides the T3 part at once, and a yes past the
    /// tolerance counts no more.
    #[test]
    fn an_unconfirmed_or_old_yes_shows_no_t3_part() {
        let mut answers = Answers::default();
        answers.membership(1, Reach::Yes);
        let later = Instant::now() + TOLERANCE + Duration::from_secs(1);
        assert!(matches!(answers.t3(later, TOLERANCE), Some((T3Allowed::No, _))));
        answers.membership(2, Reach::Unconfirmed);
        assert!(matches!(
            answers.t3(Instant::now(), TOLERANCE),
            Some((T3Allowed::No, _))
        ));
    }
}
