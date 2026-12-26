//! What the T3 threads on each Box are doing, read in the background (`t3-attention`, #462) and
//! by MCP on a miss, and kept in the shared database cache per Box record and Launch. A page and
//! its polls read only the cache, so none of them reaches a Box.

use futures_util::{StreamExt, TryStreamExt, stream};
use laravel::cache;
use laravel::time::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::agent_sessions::context::Context;
use crate::actions::dashboard::{self, HealthCounts, Row};
use crate::actions::github::GitHubSource;
use crate::actions::redact::Redactor;
use crate::actions::t3::{self, ThreadState, WaitsOn};
use crate::actions::t3_version::Versions;
use crate::actions::{box_changes, jobs, reach, sc};
use crate::models::{BoxRecord, User};

/// How many Boxes the tick reads at once.
const CONCURRENT: usize = 8;
/// A snapshot older than this is stale on the Dashboard: its threads show with their age and count nowhere.
pub const STALE_AFTER: SignedDuration = SignedDuration::from_secs(45);
const UNANSWERED: &str = "Open the thread in T3 to answer the pending request.";

/// One T3 thread. Everything but `id`, which joins it to the Box's activity, is redacted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct T3Thread {
    pub id: String,
    pub title: String,
    pub state: ThreadState,
    /// What a waiting thread asks the person.
    pub asks: Option<String>,
    pub since: Option<String>,
    #[serde(default)]
    pub waits_on: WaitsOn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub observed_at: Timestamp,
    pub threads: Vec<T3Thread>,
    pub linked_devices: usize,
    #[serde(default)]
    pub versions: Versions,
    /// The linked devices and the unused pairings, which the Box card's T3 line shows (#552). No
    /// MCP or `sc` answer has them.
    #[serde(default)]
    pub devices: Vec<t3::Device>,
    #[serde(default)]
    pub pairings: Vec<t3::Pairing>,
}

impl Snapshot {
    /// Read no longer ago than [`STALE_AFTER`].
    pub fn recent(&self) -> bool {
        Timestamp::from(laravel::now()) - STALE_AFTER <= self.observed_at
    }

    /// The snapshot as a T3 read, for the Box card (#552). Its thread titles are redacted.
    pub fn into_t3(self) -> t3::State {
        t3::State {
            devices: self.devices,
            threads: self
                .threads
                .into_iter()
                .map(|thread| t3::Thread {
                    id: thread.id,
                    title: thread.title,
                    state: thread.state,
                    request: None,
                    since: None,
                    waits_on: thread.waits_on,
                })
                .collect(),
            pairings: self.pairings,
            versions: self.versions,
        }
    }

    fn count(&self, state: ThreadState) -> usize {
        self.threads.iter().filter(|thread| thread.state == state).count()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum State {
    Running(Snapshot),
    Stopped,
    /// The Box was not listed or its T3 did not answer, with the last snapshot of this Launch that
    /// it did answer, if any, so the Dashboard can show it stale with its age (#468).
    Unknown(Option<Snapshot>),
}

fn key(record: &BoxRecord) -> String {
    format!("t3:snapshot:{}:{}", record.id, record.launched_at)
}

/// What a Box card shows of T3, from the tick's last read alone (#552).
pub enum Kept {
    Stopped,
    /// T3 did not answer since the Launch, or nothing read the Box yet.
    Unread,
    /// `stale` when the read is older than [`STALE_AFTER`] or the latest failed. A stale read
    /// names no unused pairing: it may have been used or revoked since.
    Read {
        state: t3::State,
        observed_at: Timestamp,
        stale: bool,
    },
}

pub async fn kept(record: &BoxRecord) -> laravel::Result<Kept> {
    let (mut snapshot, stale) = match cached(record).await? {
        Some(State::Stopped) => return Ok(Kept::Stopped),
        Some(State::Running(snapshot)) => {
            let stale = !snapshot.recent();
            (snapshot, stale)
        }
        Some(State::Unknown(Some(snapshot))) => (snapshot, true),
        Some(State::Unknown(None)) | None => return Ok(Kept::Unread),
    };
    if stale {
        snapshot.pairings.clear();
    }
    let observed_at = snapshot.observed_at;

    Ok(Kept::Read {
        state: snapshot.into_t3(),
        observed_at,
        stale,
    })
}

/// The cached state of the Box's current Launch. A value of an older shape is none.
pub async fn cached(record: &BoxRecord) -> laravel::Result<Option<State>> {
    Ok(cache::store("database")?
        .get::<State>(&key(record))
        .await
        .unwrap_or(None))
}

/// The tick: every recorded Box's state, from one `sc ls` and one T3 read per running Box, at
/// most [`CONCURRENT`] at once. When `sc ls` fails nothing is written and the cached states
/// expire; a Box whose read fails is `Unknown` with its last snapshot and holds up no other.
pub async fn refresh() -> laravel::Result<()> {
    let records = BoxRecord::query().get().await?;
    if records.is_empty() {
        return Ok(());
    }
    let machines = match sc::machines().await {
        Ok(machines) => machines,
        Err(error) => {
            tracing::warn!(%error, "no T3 attention this time: Sandcastle did not list the Machines");
            return Ok(());
        }
    };
    let machines = &machines;
    stream::iter(records)
        .map(|record| async move {
            let state = match machines.iter().find(|m| m.name == record.machine).map(|m| m.state) {
                // `sc connect` starts a stopped Box, and a stop or a Launch may have begun since the
                // listing: such a Box is not read, and its cached state expires.
                Some(sc::MachineState::Running) if !matches!(jobs::unfinished(&record.machine).await, Ok(None)) => {
                    return;
                }
                Some(sc::MachineState::Running) => match read(&record).await {
                    Ok(Some(snapshot)) => State::Running(snapshot),
                    Ok(None) => State::Unknown(last(&record).await),
                    Err(error) => {
                        tracing::warn!(machine = %record.machine, %error, "a Box's T3 threads were not read");
                        State::Unknown(last(&record).await)
                    }
                },
                Some(sc::MachineState::Stopped) => State::Stopped,
                None => State::Unknown(None),
            };
            if let Err(error) = put(&record, &state, SignedDuration::from_secs(60)).await {
                tracing::warn!(machine = %record.machine, %error, "a Box's T3 threads were not kept");
            }
        })
        .buffer_unordered(CONCURRENT)
        .collect::<Vec<()>>()
        .await;

    Ok(())
}

/// The last snapshot T3 gave for the Box's current Launch.
async fn last(record: &BoxRecord) -> Option<Snapshot> {
    match cached(record).await {
        Ok(Some(State::Running(snapshot) | State::Unknown(Some(snapshot)))) => Some(snapshot),
        _ => None,
    }
}

/// Drops a revoked pairing from the cached snapshot, so the Box card stops counting it down
/// before the next tick reads the Box (#552).
pub async fn revoked_pairing(record: &BoxRecord, id: &str) -> laravel::Result<()> {
    let Some(mut state) = cached(record).await? else {
        return Ok(());
    };
    if let State::Running(snapshot) | State::Unknown(Some(snapshot)) = &mut state
        && snapshot.pairings.iter().any(|pairing| pairing.id == id)
    {
        snapshot.pairings.retain(|pairing| pairing.id != id);
        put(record, &state, SignedDuration::from_secs(60)).await?;
    }
    Ok(())
}

async fn put(record: &BoxRecord, state: &State, ttl: SignedDuration) -> laravel::Result<()> {
    cache::store("database")?.put(&key(record), state, ttl).await?;
    Ok(())
}

pub async fn waiting(user: &User) -> laravel::Result<Value> {
    waiting_among(user, BoxRecord::query().get().await?).await
}

/// [`waiting`] over these Boxes alone: a Workstation's (ADR-0009, decision 18).
pub async fn waiting_among(user: &User, records: Vec<BoxRecord>) -> laravel::Result<Value> {
    let mut answers = Vec::new();
    let mut missing = Vec::new();
    for record in records {
        let source = reach::TokenFrom::Request(GitHubSource::Mcp);
        if reach::lost(user, &record, source).await?.is_some() {
            continue;
        }
        match cached(&record).await? {
            Some(state) => answers.push((record, state)),
            None => missing.push(record),
        }
    }
    if !missing.is_empty() {
        let machines = sc::machines().await.ok();
        let fresh = stream::iter(missing)
            .map(|record| {
                let machine = machines
                    .as_ref()
                    .and_then(|list| list.iter().find(|m| m.name == record.machine));
                async move {
                    let state = match machine.map(|m| m.state) {
                        Some(sc::MachineState::Running) => {
                            read(&record).await?.map_or(State::Unknown(None), State::Running)
                        }
                        Some(sc::MachineState::Stopped) => State::Stopped,
                        None => State::Unknown(None),
                    };
                    put(&record, &state, SignedDuration::from_secs(30)).await?;
                    Ok::<_, laravel::Error>((record, state))
                }
            })
            .buffer_unordered(CONCURRENT)
            .try_collect::<Vec<_>>()
            .await?;
        answers.extend(fresh);
    }
    answers.sort_by(|a, b| a.0.machine.cmp(&b.0.machine));
    let mut waiting = Vec::new();
    let mut large_context = Vec::new();
    let mut needs_a_look = Vec::new();
    let mut unknown = Vec::new();
    for (record, state) in answers {
        let rows = dashboard::rows(&record, &state).await?;
        let listed = |Row { thread, .. }: &Row| {
            thread.state == ThreadState::Waiting
                || thread.context.as_ref().is_some_and(Context::is_large)
                || dashboard::needs(&thread.live)
        };
        if !rows.iter().any(listed) {
            if let State::Unknown(_) = state {
                unknown.push(record.machine);
            }
            continue;
        }
        let known = Redactor::of_box(&record).await?;
        needs_a_look.extend(needs(&record, &rows, &known));
        match state {
            State::Running(_) => {
                for Row { id, thread } in &rows {
                    if thread.state == ThreadState::Waiting && !thread.direct {
                        waiting.push(json!({
                            "thread": known.text(id),
                            "title": thread.title,
                            "asks": thread.question.as_deref().unwrap_or(UNANSWERED),
                            "since": thread.asked_at,
                            "box": record.machine,
                        }));
                    }
                    if let Some(context) = thread.context.as_ref().filter(|context| Context::is_large(context)) {
                        large_context.push(json!({
                            "thread": known.text(id),
                            "title": thread.title,
                            "box": record.machine,
                            "context_tokens": context.context_tokens,
                            "peak_context_tokens": context.peak_context_tokens,
                            "turn_cost_usd": context.turn_cost_usd,
                            "last_turn_cost_usd": context.last_turn_cost_usd,
                            "as_of": context.as_of,
                        }));
                    }
                }
            }
            State::Unknown(_) => unknown.push(record.machine),
            State::Stopped => {}
        }
    }
    Ok(json!({"waiting":waiting,"large_context":large_context,"unknown":unknown,"needs_a_look":needs_a_look}))
}

/// The Box's waiting, looping and stalled threads, for MCP. `direct` ones run without T3, so
/// `show_thread` and `send` do not know them.
fn needs(record: &BoxRecord, rows: &[Row], known: &Redactor) -> Vec<Value> {
    rows.iter()
        .filter(|row| dashboard::needs(&row.thread.live))
        .map(|Row { id, thread }| {
            json!({
                "thread": known.text(id),
                "title": thread.title,
                "box": record.machine,
                "agent": thread.detail.as_ref().and_then(|detail| detail.agent.as_deref()),
                "direct": thread.direct,
                "health": thread.live.health,
                "phase": thread.live.phase,
                "since_commit_usd": thread.live.cost.as_ref().and_then(|cost| cost.since_commit_usd),
            })
        })
        .collect()
}

pub async fn summary(user: &User, machine: &str, state: &Value) -> laravel::Result<Value> {
    if state != "running" {
        return Ok(json!({"state":state}));
    }
    let record = reach::find_box(GitHubSource::Mcp, user, machine).await?;
    let state = match cached(&record).await? {
        Some(state @ (State::Running(_) | State::Unknown(_))) => state,
        _ => {
            let state = read(&record).await?.map_or(State::Unknown(None), State::Running);
            put(&record, &state, SignedDuration::from_secs(30)).await?;
            state
        }
    };
    let rows = dashboard::rows(&record, &state).await?;
    let mut health = HealthCounts::default();
    rows.iter().for_each(|row| health.add(&row.thread.live));
    let needs_a_look = if rows.iter().any(|row| dashboard::needs(&row.thread.live)) {
        needs(&record, &rows, &Redactor::of_box(&record).await?)
    } else {
        Vec::new()
    };
    Ok(match state {
        State::Running(snapshot) => json!({"state":"running","waiting":snapshot.count(ThreadState::Waiting),
            "working":snapshot.count(ThreadState::Working),"settled":snapshot.count(ThreadState::Settled),
            "linked_devices":snapshot.linked_devices,"health":health,"needs_a_look":needs_a_look}),
        _ => json!({"state":"unknown","health":health,"needs_a_look":needs_a_look}),
    })
}

/// One T3 read of a running Box, every text but the thread's ID redacted before anything keeps it.
/// `None` when T3 did not answer.
async fn read(record: &BoxRecord) -> laravel::Result<Option<Snapshot>> {
    let known = Redactor::of_box(record).await?;
    let with_state = box_changes::state::due(record).await?;
    if with_state {
        box_changes::state::asked(record).await?;
    }
    let (state, box_state) = t3::fetch_with_state(&record.machine, true, with_state).await?;
    if let Some(box_state) = box_state {
        box_changes::state::keep(record, &box_state).await?;
    }
    let Some(state) = state else {
        return Ok(None);
    };
    let threads = state
        .threads
        .into_iter()
        .map(|thread| T3Thread {
            asks: (thread.state == ThreadState::Waiting)
                .then(|| known.text(thread.request.as_deref().unwrap_or(UNANSWERED))),
            since: thread.since.map(|since| known.text(&since)),
            title: known.text(&thread.title),
            state: thread.state,
            waits_on: thread.waits_on,
            id: thread.id,
        })
        .collect();
    Ok(Some(Snapshot {
        observed_at: Timestamp::from(laravel::now()),
        threads,
        linked_devices: state.devices.len(),
        versions: state.versions,
        devices: state.devices,
        pairings: state.pairings,
    }))
}
