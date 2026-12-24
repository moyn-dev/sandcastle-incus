use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// What a Box last said of its tools, skill packs, skills and files (`actions::box_changes`,
/// #548). `state` is the JSON of `box_changes::BoxState`.
#[model(table = "box_states")]
pub struct RecordedState {
    pub id: u64,
    pub box_id: u64,
    pub state: String,
    pub observed_at: Timestamp,
}

/// What one Launch changed on a Box (#548). `changes`, `expected` and `differences` are JSON
/// lists of `box_changes::PartChange`.
#[model(table = "box_launch_changes")]
pub struct LaunchChange {
    pub id: u64,
    pub box_id: u64,
    pub job_id: u64,
    pub machine: String,
    #[default]
    pub update_t3: bool,
    pub outcome: LaunchOutcome,
    /// Whether the Box was read after the Launch: only after a Launch that is done, and only when
    /// it answered. `false` leaves `changes` empty.
    #[default]
    pub read_after: bool,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    /// When the state the changes are counted from was read. `None`: the Box had said nothing.
    pub before_at: Option<Timestamp>,
    pub changes: String,
    pub expected: String,
    pub differences: String,
    /// JSON of [`crate::actions::box_changes::failed::FailedUpdate`]s: what the Launch's `!!` lines
    /// say stayed at its old version.
    #[default]
    pub failed_updates: String,
}

/// One of the Kitchen's own text files by content (#548), so a preview can show what changed in
/// a file a Box got from an earlier Kitchen.
#[model(table = "kitchen_files")]
pub struct KitchenFile {
    pub id: u64,
    pub digest: String,
    pub path: String,
    pub content: String,
    pub seen_at: Timestamp,
}

/// How a Launch in the history ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum LaunchOutcome {
    Done,
    Failed,
}
