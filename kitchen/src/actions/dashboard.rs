//! What the Dashboard shows of the T3 threads (#462): each Box's threads on its row status, and
//! the person's own waiting threads and totals in the `attention` prop. Both read only what the
//! `t3-attention` tick, the activity sampler and the pull request status cached, so no page, prop
//! or poll reaches a Box or asks GitHub.

use std::collections::{BTreeMap, BTreeSet};

use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::agent_sessions::context::{self, Context};
use crate::actions::attention::{self, Snapshot, State};
use crate::actions::box_activity::{self, Thread, ThreadTool};
use crate::actions::box_list::{self, View};
use crate::actions::box_stats;
use crate::actions::pull_status::{self, Checks, PullState};
use crate::actions::t3::{ThreadState, WaitsOn};
use crate::actions::t3_version;
use crate::actions::visibility::Viewer;
use crate::models::{BoxId, BoxRecord};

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

/// The person's own Boxes at a glance, for the Dashboard's tiles and its "Waiting for you" list.
#[derive(Debug, Serialize)]
pub struct Attention {
    pub summary: Summary,
    pub waiting: Vec<Waiting>,
    /// Threads whose context is large now (#524), the largest first.
    pub large_context: Vec<LargeContext>,
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub waiting: usize,
    pub working: usize,
    pub boxes_running: usize,
    pub tokens_last_hour: i64,
    pub failing_pulls: usize,
}

#[derive(Debug, Serialize)]
pub struct Waiting {
    pub box_id: BoxId,
    pub machine: String,
    pub thread_title: String,
    pub agent: Option<String>,
    pub question: String,
    pub asked_at: Option<String>,
    /// Whether the person may open the Box's T3 and its terminal.
    pub can_reach: bool,
}

/// A running Box's thread whose context is over [`LARGE_CONTEXT`](crate::actions::agent_sessions::metrics::LARGE_CONTEXT)
/// tokens: each turn sends all of it again, so a fresh thread would cost less.
#[derive(Debug, Serialize)]
pub struct LargeContext {
    pub box_id: BoxId,
    pub machine: String,
    pub thread_title: String,
    pub context: Context,
    pub can_reach: bool,
}

fn recent(snapshot: &Snapshot) -> bool {
    Timestamp::from(laravel::now()) - attention::STALE_AFTER <= snapshot.observed_at
}

/// The snapshot of a T3 that answered the latest read no longer ago than [`attention::STALE_AFTER`].
fn fresh(state: Option<State>) -> Option<Snapshot> {
    match state {
        Some(State::Running(snapshot)) if recent(&snapshot) => Some(snapshot),
        _ => None,
    }
}

/// The Box's threads for its row. `None` when the Box is not running or nothing was read yet.
pub async fn threads(record: &BoxRecord) -> laravel::Result<Option<BoxThreads>> {
    let (snapshot, stale) = match attention::cached(record).await? {
        None | Some(State::Stopped) => return Ok(None),
        Some(State::Unknown(None)) => {
            return Ok(Some(BoxThreads {
                observed_at: None,
                stale: true,
                threads: Vec::new(),
                t3: None,
            }));
        }
        Some(State::Unknown(Some(snapshot))) => (snapshot, true),
        Some(State::Running(snapshot)) => {
            let stale = !recent(&snapshot);
            (snapshot, stale)
        }
    };
    let observed_at = Some(snapshot.observed_at);
    let t3 = Some(snapshot.versions.into());
    let mut details = box_activity::threads(record.id).await?;
    let mut contexts = context::of_threads(record).await?;
    let threads = snapshot
        .threads
        .into_iter()
        .map(|thread| DashboardThread {
            detail: details.remove(&thread.id).map(ThreadDetail::from),
            context: contexts.remove(&thread.id),
            title: thread.title,
            state: thread.state,
            question: thread.asks,
            asked_at: thread.since,
            waits_on: thread.waits_on,
        })
        .collect();

    Ok(Some(BoxThreads {
        observed_at,
        stale,
        threads,
        t3,
    }))
}

/// The person's own Boxes, launcher-alone ones included: the threads waiting for them, oldest
/// question first (an unknown time last), and the totals.
pub async fn attention(viewer: &mut Viewer<'_>) -> laravel::Result<Attention> {
    let mut summary = Summary::default();
    let mut waiting = Vec::new();
    let mut large_context = Vec::new();
    let mut failing = BTreeSet::new();
    for (record, access) in box_list::seen(viewer, View::Mine).await? {
        if let Some(activity) = box_activity::of(record.id).await? {
            summary.tokens_last_hour += activity.hour.tokens;
        }
        let pulls = pull_status::cached(&record).await?.map(|status| status.pulls);
        for pull in pulls.unwrap_or_default() {
            if matches!(pull.state, PullState::Open | PullState::Draft) && pull.checks == Checks::Failing {
                failing.insert(pull.url.to_ascii_lowercase());
            }
        }
        let Some(snapshot) = fresh(attention::cached(&record).await?) else {
            continue;
        };
        summary.boxes_running += 1;
        let count = |state| snapshot.threads.iter().filter(|thread| thread.state == state).count();
        summary.working += count(ThreadState::Working);
        let mut contexts = context::of_threads(&record).await?;
        for thread in &snapshot.threads {
            if let Some(context) = contexts.remove(&thread.id).filter(Context::is_large) {
                large_context.push(LargeContext {
                    box_id: record.box_id(),
                    machine: record.machine.clone(),
                    thread_title: thread.title.clone(),
                    context,
                    can_reach: access.can_reach(),
                });
            }
        }
        if count(ThreadState::Waiting) == 0 {
            continue;
        }
        let details: BTreeMap<String, Thread> = box_activity::threads(record.id).await?;
        for thread in snapshot.threads {
            if thread.state != ThreadState::Waiting {
                continue;
            }
            waiting.push(Waiting {
                box_id: record.box_id(),
                machine: record.machine.clone(),
                agent: details
                    .get(&thread.id)
                    .and_then(|detail| agent(detail.agent.as_deref())),
                thread_title: thread.title,
                question: thread.asks.unwrap_or_default(),
                asked_at: thread.since,
                can_reach: access.can_reach(),
            });
        }
    }
    summary.waiting = waiting.len();
    summary.failing_pulls = failing.len();
    waiting.sort_by(|a, b| {
        (a.asked_at.is_none(), &a.asked_at, a.box_id.0).cmp(&(b.asked_at.is_none(), &b.asked_at, b.box_id.0))
    });

    large_context.sort_by_key(|large| std::cmp::Reverse(large.context.context_tokens));

    Ok(Attention {
        summary,
        waiting,
        large_context,
    })
}
