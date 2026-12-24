//! What the Dashboard shows of the T3 threads (#462) and of the sessions run without T3 (#481):
//! each Box's threads on its row status, and the person's own threads waiting for them and totals
//! in the `attention` prop; [`reading`] is also what the Warnings page reads (#551). They read
//! only what the `t3-attention` tick and the activity sampler cached, so no page, prop or poll
//! reaches a Box.

use std::collections::HashMap;

use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::actions::agent_sessions::context::{self, Context};
use crate::actions::attention::{self, Snapshot, State};
use crate::actions::box_activity::{self, BoxActivity, Latest, Signals, Thread, ThreadTool};
use crate::actions::box_changes;
use crate::actions::box_list::{self, View};
use crate::actions::box_stats;
use crate::actions::health::Health;
use crate::actions::live::{self, Live, Sampled};
use crate::actions::t3::{ThreadState, WaitsOn};
use crate::actions::t3_version;
use crate::actions::visibility::Viewer;
use crate::models::{BoxId, BoxRecord};

/// A session run without T3 is shown for this long after its last record. Its agent may have been
/// killed, which nothing records.
const DIRECT_SHOWN_FOR: SignedDuration = SignedDuration::from_hours(2);

/// A running Box's threads. `stale` when the last read is older than [`attention::STALE_AFTER`]
/// or the latest failed: the threads are then those of `observed_at`, not live, and with no read
/// since the Launch there are none and `observed_at` is `None`.
#[derive(Debug, Serialize)]
pub struct BoxThreads {
    pub observed_at: Option<Timestamp>,
    pub stale: bool,
    pub threads: Vec<DashboardThread>,
    /// `None` with no read since the Launch.
    pub t3: Option<t3_version::Shown>,
}

#[derive(Debug, Serialize)]
pub struct DashboardThread {
    /// Names the thread on the page across polls; not its ID.
    pub key: String,
    /// A session run without T3: its state is its own record's.
    pub direct: bool,
    pub title: String,
    pub state: ThreadState,
    /// What a waiting thread asks, redacted.
    pub question: Option<String>,
    pub asked_at: Option<String>,
    /// The background work a working thread waits on.
    pub waits_on: WaitsOn,
    /// From the Box's newest activity sample; `None` for a thread it has not seen yet.
    pub detail: Option<ThreadDetail>,
    /// Its context and cost per turn, from the index of the Box's capture (#524). Left out for a
    /// thread whose session the index has not read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    pub live: Live,
}

#[derive(Debug, Serialize)]
pub struct ThreadDetail {
    pub agent: Option<String>,
    pub prompts: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub last_at: Option<Timestamp>,
    pub last_tool: Option<ThreadTool>,
}

/// The agent's name as the Kitchen shows it everywhere (`claude`, `codex`, `agy`), not T3's provider name.
fn agent(provider: Option<&str>) -> Option<String> {
    provider.map(box_stats::agent_key)
}

impl From<Thread> for ThreadDetail {
    fn from(thread: Thread) -> Self {
        Self {
            agent: agent(thread.agent.as_deref()),
            prompts: thread.prompts,
            tool_calls: thread.tool_calls,
            tool_errors: thread.tool_errors,
            last_at: thread.last_at,
            last_tool: thread.last_tool,
        }
    }
}

/// The person's own Boxes at a glance, for the Dashboard's tiles and its list of threads waiting
/// for an answer. What needs a look otherwise is a warning (`actions::warnings`, #551).
#[derive(Debug, Serialize)]
pub struct Attention {
    pub summary: Summary,
    /// The threads waiting for the person, the longest first.
    pub waiting: Vec<WaitingThread>,
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    #[serde(flatten)]
    pub health: HealthCounts,
    /// Threads that work, whatever their health.
    pub working: usize,
    pub boxes_running: usize,
    pub tokens_last_hour: i64,
    /// What the threads with a price spent in the last hour, at list prices.
    pub cost_last_hour_usd: f64,
    /// Working threads whose spending has no price or is not recorded.
    pub unpriced: usize,
}

/// Threads by health, those of a Box that did not answer left out.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HealthCounts {
    pub waiting: usize,
    pub looping: usize,
    pub stalled: usize,
    pub slow: usize,
    pub healthy: usize,
}

impl HealthCounts {
    pub fn add(&mut self, live: &Live) {
        match live.health {
            _ if live.stale => {}
            None => {}
            Some(Health::Waiting { .. }) => self.waiting += 1,
            Some(Health::Looping { .. }) => self.looping += 1,
            Some(Health::Stalled { .. }) => self.stalled += 1,
            Some(Health::Slow { .. }) => self.slow += 1,
            Some(Health::Healthy) => self.healthy += 1,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct WaitingThread {
    pub box_id: BoxId,
    pub machine: String,
    pub key: String,
    pub direct: bool,
    pub thread_title: String,
    pub agent: Option<String>,
    /// What the thread asks; `None` for a session run without T3, whose question is on the Box
    /// alone.
    pub question: Option<String>,
    pub live: Live,
    /// Whether the person may open the Box's T3 and its terminal.
    pub can_reach: bool,
}

fn recent(snapshot: &Snapshot, now: Timestamp) -> bool {
    now - attention::STALE_AFTER <= snapshot.observed_at
}

/// A thread of a Box with its raw ID, which no page shows.
pub struct Row {
    pub id: String,
    pub thread: DashboardThread,
}

/// Every thread to show of a Box in `state`: T3's, then the sessions run without T3, which the
/// activity sample alone knows. A thread that is not live says so in `live.stale`.
pub async fn rows(record: &BoxRecord, state: &State) -> laravel::Result<Vec<Row>> {
    if matches!(state, State::Stopped) {
        return Ok(Vec::new());
    }
    let now = Timestamp::from(laravel::now());
    let latest = box_activity::latest(record.id).await?;
    rows_with(record, state, latest, now).await
}

/// [`rows`] from an activity sample the caller read, so it can tell from the same read whether
/// the sample is fresh.
async fn rows_with(
    record: &BoxRecord,
    state: &State,
    mut latest: Option<Latest>,
    now: Timestamp,
) -> laravel::Result<Vec<Row>> {
    let (snapshot, stale) = match state {
        State::Stopped => return Ok(Vec::new()),
        State::Unknown(snapshot) => (snapshot.as_ref(), true),
        State::Running(snapshot) => (Some(snapshot), !recent(snapshot, now)),
    };
    let mut contexts = context::of_threads(record).await?;
    let sampled_at = latest.as_ref().map(|latest| latest.sampled_at);
    let old = latest.as_ref().is_some_and(|latest| latest.stale(now));
    let mut rows = Vec::new();
    for thread in snapshot.into_iter().flat_map(|snapshot| &snapshot.threads) {
        let seen = latest.as_mut().and_then(|latest| latest.threads.remove(&thread.id));
        let signals = seen.as_ref().and_then(|seen| seen.signals.as_ref());
        let sampled = sampled_at.zip(signals);
        let context = contexts
            .remove(&thread.id)
            .map(|context| live::freshen(context, sampled));
        let live = live::of(
            &live::Thread {
                state: thread.state,
                asked_at: thread.since.as_deref().and_then(|since| since.parse().ok()),
                in_background: thread.waits_on != WaitsOn::default(),
                stale,
            },
            sampled
                .map(|(at, signals)| Sampled {
                    at,
                    stale: old,
                    signals,
                })
                .as_ref(),
            context.as_ref(),
            now,
        );
        rows.push(Row {
            id: thread.id.clone(),
            thread: DashboardThread {
                key: key(&thread.id),
                direct: false,
                title: thread.title.clone(),
                state: thread.state,
                question: thread.asks.clone(),
                asked_at: thread.since.clone(),
                waits_on: thread.waits_on,
                detail: seen.map(ThreadDetail::from),
                context,
                live,
            },
        });
    }
    if let Some(latest) = latest {
        rows.extend(direct(latest, old, now));
    }

    Ok(rows)
}

fn direct(latest: Latest, stale: bool, now: Timestamp) -> impl Iterator<Item = Row> {
    let at = latest.sampled_at;
    let mut sessions: Vec<(String, Thread, Signals)> = latest
        .threads
        .into_iter()
        .filter(|(_, thread)| thread.direct)
        .filter_map(|(id, mut thread)| {
            let signals = thread.signals.take()?;
            Some((id, thread, signals))
        })
        .filter(|(_, _, signals)| {
            signals
                .last_record_at
                .is_some_and(|last| now.duration_since(last) < DIRECT_SHOWN_FOR)
        })
        .collect();
    sessions.sort_by_key(|(_, _, signals)| std::cmp::Reverse(signals.last_record_at));

    sessions.into_iter().map(move |(id, thread, signals)| {
        let waits_on = WaitsOn {
            subagents: if signals.working { 0 } else { signals.subagents },
            ..WaitsOn::default()
        };
        let state = if signals.asking {
            ThreadState::Waiting
        } else if signals.working || waits_on.subagents > 0 {
            ThreadState::Working
        } else {
            ThreadState::Settled
        };
        let asked_at = signals.last_record_at.filter(|_| signals.asking);
        let live = live::of(
            &live::Thread {
                state,
                asked_at,
                in_background: waits_on.subagents > 0,
                stale,
            },
            Some(&Sampled {
                at,
                stale,
                signals: &signals,
            }),
            None,
            now,
        );
        Row {
            thread: DashboardThread {
                key: key(&id),
                direct: true,
                title: thread.title.clone(),
                state,
                question: None,
                asked_at: asked_at.map(|at| at.to_string()),
                waits_on,
                detail: Some(ThreadDetail::from(thread)),
                context: None,
                live,
            },
            id,
        }
    })
}

fn key(id: &str) -> String {
    Sha256::digest(id)[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The Box's threads for its row. `None` when the Box is not running or nothing was read yet.
pub async fn threads(record: &BoxRecord) -> laravel::Result<Option<BoxThreads>> {
    let state = match attention::cached(record).await? {
        None | Some(State::Stopped) => return Ok(None),
        Some(state) => state,
    };
    let now = Timestamp::from(laravel::now());
    let (observed_at, stale) = match &state {
        State::Running(snapshot) => (Some(snapshot.observed_at), !recent(snapshot, now)),
        State::Unknown(snapshot) => (snapshot.as_ref().map(|snapshot| snapshot.observed_at), true),
        State::Stopped => (None, true),
    };
    let t3 = match &state {
        State::Running(snapshot) | State::Unknown(Some(snapshot)) => {
            let agents = box_changes::state::last(record)
                .await?
                .map(|observed| observed.state.t3_older_agents())
                .unwrap_or_default();
            Some(t3_version::Shown::new(
                snapshot.versions,
                t3_version::newest().await?,
                agents,
            ))
        }
        State::Unknown(None) | State::Stopped => None,
    };

    Ok(Some(BoxThreads {
        observed_at,
        stale,
        threads: rows(record, &state).await?.into_iter().map(|row| row.thread).collect(),
        t3,
    }))
}

/// A Box's threads that count now: T3's when its read is fresh, and the sessions run without T3
/// whose sample is fresh. What a Box last said before it stopped answering counts nowhere.
pub struct Reading {
    /// T3 answered lately.
    pub t3_answers: bool,
    /// The activity sampler read the Box lately. The same read as the threads' health.
    pub sampled: bool,
    /// When that sample was taken, which a thread's health is as old as.
    pub sampled_at: Option<Timestamp>,
    pub threads: Vec<DashboardThread>,
}

/// What the Box's cached state says at `now`, the one time every freshness of this read is
/// judged by. `None` when nothing was read of it.
pub async fn reading(record: &BoxRecord, now: Timestamp) -> laravel::Result<Option<Reading>> {
    let Some(state) = attention::cached(record).await? else {
        return Ok(None);
    };
    let t3_answers = matches!(&state, State::Running(snapshot) if recent(snapshot, now));
    let latest = match state {
        State::Stopped => None,
        _ => box_activity::latest(record.id).await?,
    };
    let sampled = latest.as_ref().is_some_and(|latest| !latest.stale(now));
    let sampled_at = latest.as_ref().map(|latest| latest.sampled_at);
    let threads = rows_with(record, &state, latest, now)
        .await?
        .into_iter()
        .map(|row| row.thread)
        // T3's own word still counts when only the sample is old.
        .filter(|thread| if thread.direct { !thread.live.stale } else { t3_answers })
        .collect();

    Ok(Some(Reading {
        t3_answers,
        sampled,
        sampled_at,
        threads,
    }))
}

/// The person's own Boxes, launcher-alone ones included: the threads waiting for them, and the
/// totals. `activity` is each Box's over the last hour, by record id, as the cards read it.
pub async fn attention(viewer: &mut Viewer<'_>, activity: &HashMap<u64, BoxActivity>) -> laravel::Result<Attention> {
    let mut summary = Summary::default();
    let mut waiting = Vec::new();
    let now = Timestamp::from(laravel::now());
    for (record, access) in box_list::seen(viewer, View::Mine).await? {
        if let Some(activity) = activity.get(&record.id) {
            summary.tokens_last_hour += activity.hour.tokens;
        }
        let Some(reading) = reading(&record, now).await? else {
            continue;
        };
        summary.boxes_running += usize::from(reading.t3_answers);
        for thread in reading.threads {
            summary.health.add(&thread.live);
            if thread.state == ThreadState::Working {
                summary.working += 1;
            }
            let spent = thread.live.cost.as_ref().and_then(|cost| cost.last_hour_usd);
            if !thread.live.stale {
                summary.cost_last_hour_usd += spent.unwrap_or(0.0);
            }
            if thread.state == ThreadState::Working && spent.is_none() {
                summary.unpriced += 1;
            }
            if needs(&thread.live) && matches!(thread.live.health, Some(Health::Waiting { .. })) {
                waiting.push(WaitingThread {
                    box_id: record.box_id(),
                    machine: record.machine.clone(),
                    key: thread.key,
                    direct: thread.direct,
                    thread_title: thread.title,
                    agent: thread.detail.and_then(|detail| detail.agent),
                    question: thread.question,
                    live: thread.live,
                    can_reach: access.can_reach(),
                });
            }
        }
    }
    waiting.sort_by_key(|thread| {
        let since = thread.live.health.as_ref().and_then(Health::since);
        (since.is_none(), since, thread.box_id.0)
    });

    Ok(Attention { summary, waiting })
}

/// Whether a live thread's health asks for a person.
pub fn needs(live: &Live) -> bool {
    !live.stale && live.health.as_ref().is_some_and(Health::needs_a_look)
}
