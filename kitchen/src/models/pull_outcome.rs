use laravel::model::model;
use laravel::time::Timestamp;

use crate::actions::pull_status::PullState;

/// What GitHub last said of a pull request that was made for a task (`actions::task_outcomes`).
/// `None` is what GitHub did not tell.
#[model(table = "pull_outcomes")]
#[derive(PartialEq)]
pub struct PullOutcome {
    pub id: u64,
    /// Lower case, as GitHub compares names.
    pub owner: String,
    pub repo: String,
    pub number: u64,
    /// The branch it comes from, `None` for a fork's.
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub state: PullState,
    /// Whether the checks of `head_sha` passed. `None` while they run, without any, and when the
    /// Kitchen may not read them.
    pub checks_green: Option<bool>,
    /// Lines added and removed.
    pub changed_lines: Option<i64>,
    pub merged_at: Option<Timestamp>,
    /// GitHub's `updated_at`: an older answer changes nothing.
    pub pull_updated_at: Option<Timestamp>,
    pub learned_at: Timestamp,
}

/// When the Kitchen's App asks GitHub about a task again.
#[model(table = "task_refreshes")]
pub struct TaskRefresh {
    pub id: u64,
    pub owner: String,
    pub repo: String,
    /// `issues` or `pull`.
    pub kind: String,
    pub number: u64,
    pub branch: String,
    /// The newest Launch of a Box for it.
    pub launched_at: Timestamp,
    /// `None` when its state is final, or it was idle for too long.
    pub next_at: Option<Timestamp>,
    /// Failed asks in a row.
    #[default]
    pub attempts: i64,
}
