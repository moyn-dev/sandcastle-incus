//! What a thread does now, for the Dashboard and MCP: its health with the reason, what runs, its
//! context, cost, last progress and modes, from the Box's newest activity sample. Pure: the
//! callers read the sample, T3's cached state and the session index.

use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::agent_sessions::context::Context;
use crate::actions::agent_sessions::{Turn, pricing};
use crate::actions::box_activity::{Signals, Spent};
use crate::actions::health::{self, Health};
use crate::actions::t3::ThreadState;

/// The context window of each model, where neither the agent nor T3 names it.
const WINDOWS: &[(&str, i64)] = &[
    ("claude-fable-5-2", 1_000_000),
    ("claude-fable-5-1", 1_000_000),
    ("claude-fable-5", 1_000_000),
    ("claude-mythos-5-2", 1_000_000),
    ("claude-mythos-5-1", 1_000_000),
    ("claude-opus-5-5", 1_000_000),
    ("claude-opus-5", 1_000_000),
    ("claude-opus-4-8", 1_000_000),
    ("claude-opus-4-7", 1_000_000),
    ("claude-opus-4-6", 1_000_000),
    ("claude-sonnet-5-5", 1_000_000),
    ("claude-sonnet-5", 1_000_000),
    ("claude-sonnet-4-6", 1_000_000),
    ("claude-haiku-5-5", 1_000_000),
    ("claude-haiku-4-5", 200_000),
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Live {
    /// `None` for a settled thread.
    pub health: Option<Health>,
    /// The Box did not answer lately: everything here is as it was last read, and counts nowhere.
    pub stale: bool,
    pub phase: Option<Phase>,
    pub context: Option<ContextNow>,
    pub cost: Option<Cost>,
    pub progress: Option<Progress>,
    pub modes: Option<Modes>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Phase {
    Waiting {
        since: Option<Timestamp>,
    },
    Tool {
        tool: String,
        text: Option<String>,
        since: Option<Timestamp>,
    },
    /// The thread waits on its own subagents, commands or monitors.
    Background,
    /// The model answers a prompt or a tool's result.
    Model {
        since: Option<Timestamp>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextNow {
    pub tokens: i64,
    /// `None` for a model whose window is not known.
    pub window: Option<i64>,
    /// Percent of the window.
    pub share: Option<i64>,
    pub growth: Option<i64>,
    pub as_of: Timestamp,
}

/// Estimates at list prices, `None` for a model without one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cost {
    /// What the thread spent in the last hour: its burn rate.
    pub last_hour_usd: Option<f64>,
    /// Since the last commit, or since the session began when it has none.
    pub since_commit_usd: Option<f64>,
}

/// When each last happened, `None` when it has not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub edit_at: Option<Timestamp>,
    pub test_at: Option<Timestamp>,
    pub commit_at: Option<Timestamp>,
    pub push_at: Option<Timestamp>,
}

/// The agent's or T3's own words, `None` for one it does not record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Modes {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission: Option<String>,
    pub plan: Option<bool>,
    pub subagents: usize,
}

/// What the newest activity sample says of a thread.
pub struct Sampled<'a> {
    pub at: Timestamp,
    pub stale: bool,
    pub signals: &'a Signals,
}

/// What T3 says of the thread, or the session itself for one run without T3.
pub struct Thread {
    pub state: ThreadState,
    pub asked_at: Option<Timestamp>,
    pub in_background: bool,
    pub stale: bool,
}

pub fn of(thread: &Thread, sampled: Option<&Sampled>, index: Option<&Context>, now: Timestamp) -> Live {
    // Only `waiting` rests on T3's word alone. The other rules judge an old sample at its own time:
    // that the sampler stopped does not make the agent stalled or its tool slow.
    let old = thread.state == ThreadState::Working && sampled.is_some_and(|sampled| sampled.stale);
    let judged_at = sampled.filter(|_| old).map_or(now, |sampled| sampled.at);
    let session = sampled.map(|sampled| sampled.signals);

    Live {
        health: health::health(
            &health::Signals {
                state: thread.state,
                asked_at: thread.asked_at,
                in_background: thread.in_background,
                session,
            },
            judged_at,
        ),
        stale: thread.stale || old,
        phase: phase(thread, session),
        context: context(sampled, index),
        cost: session.and_then(cost),
        progress: session.map(|session| Progress {
            edit_at: session.edit_at,
            test_at: session.test_at,
            commit_at: session.commit_at,
            push_at: session.push_at,
        }),
        modes: session.map(|session| Modes {
            model: session.model.clone(),
            effort: session.effort.clone(),
            permission: session.permission_mode.clone(),
            plan: session.plan_mode,
            subagents: session.subagents,
        }),
    }
}

fn phase(thread: &Thread, session: Option<&Signals>) -> Option<Phase> {
    let running = session.and_then(|session| session.running.as_ref());
    match (thread.state, running) {
        (ThreadState::Settled, _) => None,
        (ThreadState::Waiting, _) => Some(Phase::Waiting { since: thread.asked_at }),
        (ThreadState::Working, Some(running)) => Some(Phase::Tool {
            tool: running.tool.clone(),
            text: running.text.clone(),
            since: running.at,
        }),
        (ThreadState::Working, None) if thread.in_background => Some(Phase::Background),
        (ThreadState::Working, None) => Some(Phase::Model {
            since: session
                .filter(|session| session.working)
                .and_then(|session| session.model_since),
        }),
    }
}

/// The newer of the sample's and the session index's context.
fn context(sampled: Option<&Sampled>, index: Option<&Context>) -> Option<ContextNow> {
    let session = sampled.map(|sampled| sampled.signals);
    let window = session.and_then(|session| session.context_window.or_else(|| window_of(session.model.as_deref()?)));
    let of_sample = sampled.and_then(|sampled| Some((sampled.signals.context_tokens?, sampled.at)));
    let of_index = index.map(|index| (index.context_tokens, index.as_of));
    let (tokens, as_of) = match (of_sample, of_index) {
        (Some(sample), Some(index)) if sample.1 < index.1 => index,
        (sample, index) => sample.or(index)?,
    };

    Some(ContextNow {
        tokens,
        window,
        share: window.filter(|window| *window > 0).map(|window| tokens * 100 / window),
        growth: session.and_then(|session| session.context_growth),
        as_of,
    })
}

/// Takes the sample's context into the index's numbers when the sample is newer, so every list
/// that shows a context shows the same one.
pub fn freshen(mut index: Context, sampled: Option<(Timestamp, &Signals)>) -> Context {
    if let Some((at, signals)) = sampled
        && let Some(tokens) = signals.context_tokens
        && at > index.as_of
    {
        // Another context than the index's last turn is a turn after the compaction.
        index.compacted &= tokens == index.context_tokens;
        index.context_tokens = tokens;
        index.peak_context_tokens = index.peak_context_tokens.max(tokens);
        index.as_of = at;
    }

    index
}

/// The window of a model by its exact id, a date after it aside.
fn window_of(model: &str) -> Option<i64> {
    let undated = match model.rsplit_once('-') {
        Some((family, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => family,
        _ => model,
    };

    WINDOWS
        .iter()
        .find(|(known, _)| *known == undated)
        .map(|(_, window)| *window)
}

fn cost(session: &Signals) -> Option<Cost> {
    let price = |spent: &Spent| usd(spent, session.model.as_deref());

    Some(Cost {
        last_hour_usd: price(session.last_hour.as_ref()?),
        since_commit_usd: price(session.spent.as_ref()?),
    })
}

/// `None` when a model that took part has no price, for nothing spent when `model` has none.
fn usd(spent: &Spent, model: Option<&str>) -> Option<f64> {
    let of = |model: &str, [input, cache_read, cache_write_5m, cache_write_1h, output]: [i64; 5]| {
        pricing::turn_cost(&Turn {
            model: Some(model.to_owned()),
            input,
            cache_read,
            cache_write_5m,
            cache_write_1h,
            output,
        })
    };
    if spent.is_empty() {
        return of(model?, [0; 5]);
    }

    spent.iter().map(|(model, tokens)| of(model, *tokens)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn working() -> Thread {
        Thread {
            state: ThreadState::Working,
            asked_at: None,
            in_background: false,
            stale: false,
        }
    }

    fn signals() -> Signals {
        Signals {
            working: true,
            last_record_at: Some(at(0)),
            model: Some("claude-opus-5-5".into()),
            context_tokens: Some(250_000),
            ..Signals::default()
        }
    }

    fn live(signals: &Signals, stale: bool) -> Live {
        let sampled = Sampled {
            at: at(30),
            stale,
            signals,
        };
        of(&working(), Some(&sampled), None, at(3_600))
    }

    #[test]
    fn an_old_sample_is_judged_at_its_own_time_and_is_stale() {
        assert_eq!(live(&signals(), false).health, Some(Health::Stalled { since: at(0) }));
        let old = live(&signals(), true);
        assert_eq!(old.health, Some(Health::Healthy));
        assert!(old.stale);
    }

    #[test]
    fn a_window_or_a_price_that_is_not_known_is_none() {
        let known = live(&signals(), false).context.unwrap();
        assert_eq!((known.window, known.share), (Some(1_000_000), Some(25)));
        let unknown = live(
            &Signals {
                model: Some("gemini-4-neon".into()),
                spent: Some(Spent::from([("gemini-4-neon".into(), [1, 0, 0, 0, 1])])),
                last_hour: Some(Spent::new()),
                ..signals()
            },
            false,
        );
        let context = unknown.context.unwrap();
        assert_eq!((context.tokens, context.window, context.share), (250_000, None, None));
        let cost = unknown.cost.unwrap();
        assert_eq!((cost.last_hour_usd, cost.since_commit_usd), (None, None));
        assert_eq!(window_of("claude-opus-5-6"), None);
        assert_eq!(window_of("claude-haiku-4-5-20251001"), Some(200_000));
    }

    #[test]
    fn a_commit_just_now_leaves_nothing_spent_since() {
        let cost = live(
            &Signals {
                spent: Some(Spent::new()),
                last_hour: Some(Spent::from([("claude-opus-5-5".into(), [0, 0, 0, 0, 100_000])])),
                ..signals()
            },
            false,
        )
        .cost
        .unwrap();
        assert_eq!(cost.since_commit_usd, Some(0.0));
        assert!((cost.last_hour_usd.unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn an_agent_that_records_no_spending_has_no_cost() {
        assert_eq!(live(&signals(), false).cost, None);
    }
}
