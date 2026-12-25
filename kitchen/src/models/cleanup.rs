use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use super::box_record::TargetState;
use crate::actions::github::Repository;
use crate::actions::launch::stored_repository;

/// A setting a Kitchen admin changed in a page. It wins over the deploy's value from then on.
#[model(table = "kitchen_settings")]
pub struct Setting {
    pub id: u64,
    pub name: String,
    pub value: String,
    /// Who set it.
    pub user_id: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// What Cleanup does. `Report` runs the same rules as `Act` and changes nothing on a Box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum CleanupMode {
    Off,
    Report,
    Act,
}

impl CleanupMode {
    pub fn parse(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "report" => Some(Self::Report),
            "act" => Some(Self::Act),
            _ => None,
        }
    }
}

/// What a run of Cleanup last read of a Box.
#[model(table = "box_watches")]
pub struct BoxWatch {
    pub id: u64,
    pub machine: String,
    /// Whether the Machine ran when this was read. A watch of a stopped Box says nothing of a
    /// Box that runs now.
    pub running: bool,
    pub activity: Activity,
    /// When a person or an agent last did something on the Box, as far as a run could tell.
    pub active_at: Option<Timestamp>,
    /// Why the activity is not known, or what it was measured by.
    pub note: Option<String>,
    /// When a run last saw the Machine running. A work note older than this is no note: the Box
    /// ran after it was taken.
    pub seen_running_at: Option<Timestamp>,
    /// The issue's or pull request's state, when the run that read this could learn it.
    pub target_state: Option<TargetState>,
    /// How often in a row Cleanup's delete started the Box and could not read its activity.
    pub unreadable_count: u32,
    /// Why the last of those readings failed.
    pub unreadable_why: Option<String>,
    /// When it failed. A count from before the Box's last Launch is no count.
    pub unreadable_at: Option<Timestamp>,
    pub observed_at: Timestamp,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    /// An agent works on the Box right now.
    Working,
    /// Nobody works on it now; `active_at` says since when.
    Idle,
    /// The Box did not say. Not knowing is not unused.
    Unknown,
}

impl TargetState {
    pub fn is_closed(self) -> bool {
        self != Self::Open
    }
}

/// One run of Cleanup over the Boxes. At most one runs at a time; a unique index enforces it.
#[model]
pub struct CleanupRun {
    pub id: u64,
    /// The mode it ran in, which may have changed since.
    pub mode: CleanupMode,
    /// The Kitchen admin who started it. `None`: the scheduler.
    pub user_id: Option<u64>,
    pub state: RunState,
    pub summary: Option<String>,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    /// It looked at every Box it could.
    Checked,
    /// Sandcastle did not list the Boxes, so nothing was looked at.
    Skipped,
    Failed,
}

/// What a run did to one Box, or in report mode would have done.
#[model]
pub struct CleanupNote {
    pub id: u64,
    pub cleanup_run_id: u64,
    pub machine: String,
    pub owner: String,
    pub repo: String,
    pub what: NoteKind,
    pub why: String,
    pub created_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    WouldStop,
    WouldDelete,
    Stopped,
    StopFailed,
    /// A delete job was started. The job's page says how it ended.
    Deleting,
    DeleteFailed,
}

impl NoteKind {
    pub fn words(self) -> &'static str {
        match self {
            Self::WouldStop => "would stop",
            Self::WouldDelete => "would delete",
            Self::Stopped => "stopped",
            Self::StopFailed => "stop failed",
            Self::Deleting => "delete started",
            Self::DeleteFailed => "delete failed",
        }
    }
}

impl CleanupNote {
    /// The repository, `None` for a note about a Box for a link.
    pub fn repository(&self) -> laravel::Result<Option<Repository>> {
        stored_repository(&self.owner, &self.repo)
    }
}
