use laravel::db;
use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::links::material::Content;
use crate::actions::links::prompt::Action;

/// A Link preview kept for its person (#613): only `actions::links::drafts` writes it, and only its
/// person reads it. Every text in `thread`, `title` and `summary` is a stranger's or a model's.
#[model(table = "link_drafts")]
pub struct LinkDraft {
    pub id: u64,
    pub user_id: u64,
    /// The canonical link, such as `https://x.com/i/status/42` or an article's.
    pub url: String,
    /// `x` or `web`.
    pub source: String,
    pub thread: StoredContent,
    pub summary_state: SummaryState,
    /// Why there is no summary, a sentence for the page.
    pub summary_note: Option<String>,
    pub title: Option<String>,
    pub summary: Option<String>,
    /// The public repositories GitHub confirmed.
    pub repositories: Repositories,
    pub action: Action,
    pub prompt: String,
    /// Whether the person changed the prompt since the Kitchen last wrote it.
    pub edited: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum SummaryState {
    Pending,
    Done,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, db::Json)]
pub struct StoredContent(pub Content);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, db::Json)]
pub struct Repositories(pub Vec<String>);
