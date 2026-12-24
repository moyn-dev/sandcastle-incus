use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// One build of an image the Kitchen saw in the Launch Project (#576): for now the Box image's
/// `kitchen-box-<UTC time>` builds. `tools` is the JSON object of mise names and versions its
/// alias's description named, `None` for a build from before the description or a bad one.
#[model(table = "image_builds")]
pub struct ImageBuild {
    pub id: u64,
    pub kind: ImageKind,
    pub alias: String,
    pub fingerprint: String,
    pub repository_id: Option<u64>,
    pub base_fingerprint: Option<String>,
    pub built_at: Timestamp,
    pub tools: Option<String>,
    pub first_seen_at: Timestamp,
    pub last_seen_at: Timestamp,
    /// When the Launch Project stopped listing it.
    pub gone_at: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ImageKind {
    Box,
    Repository,
}
