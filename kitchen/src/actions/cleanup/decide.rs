//! What is in store for one Box. `decide` is the only place that turns what is known of a Box
//! into "stop", "delete" or "keep"; a run in act mode, a run in report mode and the page all ask
//! it. It reads no clock and touches nothing: it names the time an action is due.

use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::models::{Activity, BoxRecord, BoxWatch, TargetState, Work};

/// Cleanup's waits, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    /// A running Box nobody used for this long is stopped.
    pub idle: i64,
    /// A stopped Box whose work is all pushed is deleted after this long.
    pub stopped: i64,
    /// The same, when its issue or pull request is closed or merged.
    pub closed: i64,
    /// How long after a run the scheduler starts the next.
    pub every: i64,
}

/// What is known of a Box when its fate is decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub running: bool,
    /// Of a running Box. Not read for a stopped one.
    pub used: Used,
    /// What the last stop through the Kitchen found, and when. `None` when nobody looked, or
    /// when the Box was launched or seen running after the look.
    pub work: Option<(Work, Timestamp)>,
    pub target: Target,
    pub is_pull_request: bool,
    /// Set once Cleanup's delete could not read the Box [`UNREADABLE_LIMIT`] times in a row since
    /// its last Launch: why the last reading failed.
    pub gave_up: Option<String>,
}

/// After this many failed readings in a row Cleanup stops asking a Box by itself. Each one
/// starts and stops the Box, and a Box that never answers would get that on every run for good.
pub const UNREADABLE_LIMIT: u32 = 3;

/// What is known of the Box's issue or pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The Box is for a repository: there is nothing to close.
    Nothing,
    /// It has one and its state could not be learned.
    Unknown,
    Known(TargetState),
}

/// When a running Box was last used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Used {
    /// No run has read this Box since it runs.
    NotRead,
    /// The Box was asked and the answer is not known, with why. Not knowing is not unused.
    Unknown(String),
    /// An agent works on it now.
    Working,
    Last(Timestamp),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outlook {
    Keep { why: String },
    Stop { due: Timestamp, why: String },
    Delete { due: Timestamp, why: String },
}

/// What a run does to a Box now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Stop,
    Delete,
}

impl Outlook {
    /// The action, when its time has come.
    pub fn due(&self, now: Timestamp) -> Option<Action> {
        match self {
            Self::Stop { due, .. } if *due <= now => Some(Action::Stop),
            Self::Delete { due, .. } if *due <= now => Some(Action::Delete),
            _ => None,
        }
    }

    pub fn why(&self) -> &str {
        match self {
            Self::Keep { why } | Self::Stop { why, .. } | Self::Delete { why, .. } => why,
        }
    }
}

pub fn when(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

/// A running Box is stopped once nobody used it for `rules.idle`. A stopped Box is deleted once
/// it has been stopped for `rules.stopped`, or `rules.closed` when its issue or pull request is
/// known to be closed, and only when the stop found all its work pushed. Everything else is kept,
/// and so is a Box whose activity Cleanup's delete gave up reading: that one needs a person.
pub fn decide(facts: &Facts, rules: &Rules) -> Outlook {
    let keep = |why: &str| Outlook::Keep { why: why.to_owned() };

    if facts.running {
        return match &facts.used {
            Used::NotRead => keep("not checked yet"),
            Used::Unknown(why) => keep(&format!("its activity could not be read: {why}")),
            Used::Working => keep("an agent is working on it"),
            Used::Last(at) => Outlook::Stop {
                due: *at + rules.idle.seconds(),
                why: format!("nobody worked on it since {}", when(*at)),
            },
        };
    }

    match facts.work {
        None => keep("nobody looked for work that was not pushed when it stopped"),
        Some((Work::NotPushed, _)) => keep("it holds work that was not pushed"),
        Some((Work::Clean, stopped_at)) => {
            if let Some(why) = &facts.gave_up {
                return keep(&format!("needs a person: activity could not be read ({why})"));
            }
            let closed = match facts.target {
                Target::Known(state) if state.is_closed() => Some(state),
                _ => None,
            };
            let mut why = format!("stopped since {}, its work pushed", when(stopped_at));
            if let Some(state) = closed {
                why.push_str(&format!(
                    ", its {} {}",
                    if facts.is_pull_request { "pull request" } else { "issue" },
                    if state == TargetState::Merged {
                        "merged"
                    } else {
                        "closed"
                    },
                ));
            }
            let wait = match facts.target {
                Target::Known(state) if state.is_closed() => rules.closed,
                Target::Known(_) | Target::Nothing => rules.stopped,
                // Not knowing never shortens the wait, whichever of the two is longer.
                Target::Unknown => rules.stopped.max(rules.closed),
            };

            Outlook::Delete {
                due: stopped_at + wait.seconds(),
                why,
            }
        }
    }
}

impl Facts {
    /// The facts of a Box from its record, what Cleanup last read of it, and whether its Machine
    /// runs now.
    pub fn of(record: &BoxRecord, watch: Option<&BoxWatch>, running: bool) -> Self {
        let used = match watch {
            // A watch of the Box while it was stopped says nothing of the Box that runs now.
            Some(watch) if watch.running => match (watch.activity, watch.active_at) {
                (Activity::Working, _) => Used::Working,
                (Activity::Idle, Some(at)) => Used::Last(at),
                (Activity::Idle, None) => Used::NotRead,
                (Activity::Unknown, _) => {
                    Used::Unknown(watch.note.clone().unwrap_or_else(|| "the Box did not say".to_owned()))
                }
            },
            _ => Used::NotRead,
        };
        let seen_running_at = watch.and_then(|watch| watch.seen_running_at);
        let work = record
            .work_since_launch()
            .zip(record.work_checked_at)
            .filter(|(_, checked_at)| seen_running_at.is_none_or(|seen| *checked_at >= seen));

        Self {
            running,
            used,
            work,
            target: match (record.number, watch.and_then(|watch| watch.target_state)) {
                (None, _) => Target::Nothing,
                (Some(_), Some(state)) => Target::Known(state),
                (Some(_), None) => Target::Unknown,
            },
            is_pull_request: record.kind == "pull",
            gave_up: watch
                .filter(|watch| {
                    watch.unreadable_count >= UNREADABLE_LIMIT
                        && watch.unreadable_at.is_some_and(|at| at >= record.launched_at)
                })
                .map(|watch| {
                    watch
                        .unreadable_why
                        .clone()
                        .unwrap_or_else(|| "the Box did not say".to_owned())
                }),
        }
    }
}
