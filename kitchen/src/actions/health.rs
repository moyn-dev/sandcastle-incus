//! A running thread's health (docs/session-insights.md, "Live health"): one pure function over what
//! T3 says of the thread and what `activity.py` read of its session. The page builds the sentence
//! from the numbers each variant carries.

use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::actions::box_activity;
use crate::actions::t3::ThreadState;

/// The same call failed this often in a row, with the same error.
pub const LOOP_FAILURES: u32 = 3;
/// Nothing was recorded for this long while the agent works and no tool runs.
pub const STALLED_AFTER: SignedDuration = SignedDuration::from_mins(10);
/// A tool has run for more than this many times its usual time.
pub const SLOW_FACTOR: i64 = 2;
/// And for this long at least.
pub const SLOW_AFTER: SignedDuration = SignedDuration::from_mins(5);

/// In the order the rules are tried: the first that matches wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Health {
    Waiting {
        since: Option<Timestamp>,
    },
    Looping {
        since: Option<Timestamp>,
        times: u32,
        tool: String,
        text: Option<String>,
    },
    Stalled {
        since: Timestamp,
    },
    Slow {
        since: Timestamp,
        usual_seconds: i64,
        tool: String,
        text: Option<String>,
    },
    Healthy,
}

impl Health {
    /// Its place in the contract's order, the most urgent first.
    pub fn rank(&self) -> u8 {
        match self {
            Self::Waiting { .. } => 0,
            Self::Looping { .. } => 1,
            Self::Stalled { .. } => 2,
            Self::Slow { .. } => 3,
            Self::Healthy => 4,
        }
    }

    pub fn since(&self) -> Option<Timestamp> {
        match self {
            Self::Waiting { since } | Self::Looping { since, .. } => *since,
            Self::Stalled { since } | Self::Slow { since, .. } => Some(*since),
            Self::Healthy => None,
        }
    }

    /// Whether a person should look at the thread now.
    pub fn needs_a_look(&self) -> bool {
        matches!(self, Self::Waiting { .. } | Self::Looping { .. } | Self::Stalled { .. })
    }
}

pub struct Signals<'a> {
    pub state: ThreadState,
    /// Since when a waiting thread waits.
    pub asked_at: Option<Timestamp>,
    /// The thread waits on its own subagents, commands or monitors.
    pub in_background: bool,
    /// `None` when the sampler has not seen the thread: then no rule but `waiting` can match.
    pub session: Option<&'a box_activity::Signals>,
}

/// `None` for a settled thread, which has no health.
pub fn health(signals: &Signals, now: Timestamp) -> Option<Health> {
    match signals.state {
        ThreadState::Settled => return None,
        ThreadState::Waiting => {
            return Some(Health::Waiting {
                since: signals.asked_at,
            });
        }
        ThreadState::Working => {}
    }
    let Some(session) = signals.session else {
        return Some(Health::Healthy);
    };
    if let Some(run) = session.failures.as_ref().filter(|run| run.count >= LOOP_FAILURES) {
        return Some(Health::Looping {
            since: run.since,
            times: run.count,
            tool: run.tool.clone(),
            text: run.text.clone(),
        });
    }
    if let Some(running) = &session.running {
        return Some(match (running.at, running.usual_seconds) {
            (Some(since), Some(usual_seconds))
                if now.duration_since(since) >= SLOW_AFTER
                    && now.duration_since(since).as_secs() > SLOW_FACTOR * usual_seconds =>
            {
                Health::Slow {
                    since,
                    usual_seconds,
                    tool: running.tool.clone(),
                    text: running.text.clone(),
                }
            }
            _ => Health::Healthy,
        });
    }
    // A session whose own record ended its turn has not caught up with T3, whose word is newer.
    match session.last_record_at {
        Some(since) if session.working && !signals.in_background && now.duration_since(since) >= STALLED_AFTER => {
            Some(Health::Stalled { since })
        }
        _ => Some(Health::Healthy),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::box_activity::{FailureRun, RunningTool};

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn session() -> box_activity::Signals {
        box_activity::Signals {
            working: true,
            last_record_at: Some(at(0)),
            ..Default::default()
        }
    }

    fn failed(count: u32) -> Option<FailureRun> {
        Some(FailureRun {
            count,
            hash: "h".into(),
            tool: "Bash".into(),
            text: Some("cargo test".into()),
            since: Some(at(-60)),
            at: Some(at(0)),
        })
    }

    fn running(usual_seconds: Option<i64>) -> Option<RunningTool> {
        Some(RunningTool {
            at: Some(at(0)),
            tool: "Bash".into(),
            text: Some("cargo test".into()),
            usual_seconds,
        })
    }

    fn of(state: ThreadState, session: Option<&box_activity::Signals>, now: i64) -> Option<Health> {
        let signals = Signals {
            state,
            asked_at: Some(at(-5)),
            in_background: false,
            session,
        };
        health(&signals, at(now))
    }

    fn working(session: &box_activity::Signals, now: i64) -> Health {
        of(ThreadState::Working, Some(session), now).expect("a working thread has a health")
    }

    fn slow(usual_seconds: i64) -> Health {
        Health::Slow {
            since: at(0),
            usual_seconds,
            tool: "Bash".into(),
            text: Some("cargo test".into()),
        }
    }

    #[test]
    fn a_settled_thread_has_no_health_whatever_its_session_did() {
        let session = box_activity::Signals {
            failures: failed(9),
            ..session()
        };
        assert_eq!(of(ThreadState::Settled, Some(&session), 9_000), None);
    }

    #[test]
    fn waiting_is_t3s_word_and_comes_before_every_other_rule() {
        let session = box_activity::Signals {
            failures: failed(9),
            running: running(Some(1)),
            ..session()
        };
        assert_eq!(
            of(ThreadState::Waiting, Some(&session), 9_000),
            Some(Health::Waiting { since: Some(at(-5)) })
        );
    }

    #[test]
    fn three_identical_failures_are_a_loop_and_two_are_not() {
        let mut session = box_activity::Signals {
            failures: failed(2),
            running: running(Some(100)),
            ..session()
        };
        assert_eq!(working(&session, 10), Health::Healthy);
        session.failures = failed(3);
        let looping = Health::Looping {
            since: Some(at(-60)),
            times: 3,
            tool: "Bash".into(),
            text: Some("cargo test".into()),
        };
        assert_eq!(working(&session, 10), looping);
        assert_eq!(working(&session, 9_000), looping, "before slow and stalled");
    }

    #[test]
    fn ten_minutes_without_a_record_are_stalled() {
        assert_eq!(working(&session(), 599), Health::Healthy);
        assert_eq!(working(&session(), 600), Health::Stalled { since: at(0) });
    }

    #[test]
    fn a_tool_background_work_or_an_ended_turn_is_not_stalled() {
        let with_tool = box_activity::Signals {
            running: running(None),
            ..session()
        };
        assert_eq!(working(&with_tool, 9_000), Health::Healthy);
        let ended = box_activity::Signals {
            working: false,
            ..session()
        };
        assert_eq!(working(&ended, 9_000), Health::Healthy);
        let session = session();
        let waits = Signals {
            state: ThreadState::Working,
            asked_at: None,
            in_background: true,
            session: Some(&session),
        };
        assert_eq!(health(&waits, at(9_000)), Some(Health::Healthy));
    }

    #[test]
    fn a_tool_is_slow_past_twice_its_usual_time_and_from_five_minutes_on() {
        let with = |usual| box_activity::Signals {
            running: running(Some(usual)),
            ..session()
        };
        assert_eq!(
            working(&with(240), 480),
            Health::Healthy,
            "twice is not more than twice"
        );
        assert_eq!(working(&with(240), 481), slow(240));
        assert_eq!(working(&with(10), 299), Health::Healthy);
        assert_eq!(working(&with(10), 300), slow(10));
    }

    #[test]
    fn a_thread_the_sampler_has_not_seen_is_healthy_while_it_works() {
        assert_eq!(of(ThreadState::Working, None, 9_000), Some(Health::Healthy));
    }
}
