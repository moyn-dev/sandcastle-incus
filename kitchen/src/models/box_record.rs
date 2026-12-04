use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::github::Repository;
use crate::actions::launch::{BoxName, LaunchTarget};

/// The Kitchen's record of a Box: the Machine it launched for one Launch Target. The type is not
/// called `Box` because that name would hide Rust's own `Box` wherever it is imported.
#[model(table = "boxes")]
pub struct BoxRecord {
    pub id: u64,
    /// The Box's name, which is its Machine's name in the Launch Project.
    pub machine: String,
    /// The launcher.
    pub user_id: u64,
    pub owner: String,
    pub repo: String,
    /// `repo`, `issues` or `pull`, the words of `box.sh` and of the Kitchen's URLs.
    pub kind: String,
    pub number: Option<u64>,
    pub branch: String,
    /// The issue's or pull request's title, as of the last launch.
    pub title: Option<String>,
    /// When the last launch was started.
    pub launched_at: Timestamp,
    /// How the last finished launch ended. `None` until one has finished.
    pub last_launch: Option<LaunchResult>,
    /// When a pairing link was last given out.
    pub paired_at: Option<Timestamp>,
    /// Whether the issue or pull request is open, as GitHub's last webhook said. `None` for a
    /// repository's Box, and until a webhook arrives.
    pub target_state: Option<TargetState>,
    /// When GitHub last changed the issue or pull request, as of the newest webhook taken. A
    /// delivery that is older changes nothing.
    pub target_updated_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum LaunchResult {
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum TargetState {
    Open,
    Closed,
    /// A pull request that was merged.
    Merged,
}

impl BoxRecord {
    /// What the Box is for. A record only ever holds a target that was valid when it was written.
    pub fn target(&self) -> laravel::Result<LaunchTarget> {
        let repository: Repository = format!("{}/{}", self.owner, self.repo).parse()?;

        Ok(LaunchTarget::from_words(repository, &self.kind, self.number)?)
    }

    pub fn name(&self) -> laravel::Result<BoxName> {
        Ok(self.machine.parse()?)
    }
}
