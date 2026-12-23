use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// One occurrence of a warning of a person's own Box (#551). Only the background tick
/// (`actions::warnings::write`) opens, keeps and closes one; a person sets `dismissed_at` alone.
#[model(table = "warnings")]
pub struct Warning {
    pub id: u64,
    /// Whose warning: the launcher of the Box it is about.
    pub user_id: u64,
    /// The Box's record; `None` for a pull request's, which several Boxes can list.
    pub box_id: Option<u64>,
    pub kind: WarningKind,
    /// What it is about: a thread's key, a session's key or a pull request's lower-case url.
    pub subject: String,
    /// Which occurrence, where the cache says: a health's `since`, a context's
    /// `large_since_turn`, a pull request's head SHA. A known marker that changes is another
    /// occurrence; an unknown one is none.
    pub marker: Option<String>,
    pub opened_at: Timestamp,
    /// The last tick that saw the condition. A row not seen lately is not counted or listed.
    pub last_seen_at: Timestamp,
    pub closed_at: Option<Timestamp>,
    pub dismissed_at: Option<Timestamp>,
}

/// In the order the Warnings page lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum WarningKind {
    Looping,
    Stalled,
    FailingPull,
    LargeContext,
}
