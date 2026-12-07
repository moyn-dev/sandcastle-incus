use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::github::Repository;
use crate::actions::launch::LaunchTarget;

/// A deleted Box's page in the brain: whether it is written, and of the run what the
/// repository's page in the brain lists. There is one per archive, made when the Box is deleted
/// while the brain is configured, and it stays when the archive expires.
#[model]
pub struct Summary {
    pub id: u64,
    pub archive_id: u64,
    pub machine: String,
    pub owner: String,
    pub repo: String,
    pub kind: String,
    pub number: Option<u64>,
    /// The Box's launcher.
    pub login: String,
    pub title: Option<String>,
    pub deleted_at: Timestamp,
    pub state: SummaryState,
    /// The page's slug in the brain, decided at the first attempt and unique among summaries. The
    /// page is there once the state is written.
    pub slug: Option<String>,
    /// Why the last attempt wrote no page, in a sentence free of secrets.
    pub error: Option<String>,
    pub tries: u32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum SummaryState {
    /// Queued, or waiting between attempts.
    Pending,
    Written,
    /// Every attempt failed. The page is not tried again.
    Failed,
}

impl Summary {
    pub fn repository(&self) -> laravel::Result<Repository> {
        Ok(format!("{}/{}", self.owner, self.repo).parse()?)
    }

    pub fn target(&self) -> laravel::Result<LaunchTarget> {
        Ok(LaunchTarget::from_words(self.repository()?, &self.kind, self.number)?)
    }
}
