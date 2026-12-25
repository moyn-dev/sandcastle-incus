use laravel::model::model;
use laravel::time::Timestamp;

use crate::actions::boxes::Audience;
use crate::actions::github::Repository;
use crate::actions::launch::{Target, stored_repository};

/// What is kept of a deleted Box: its agent sessions as a `.tar.zst` in the Kitchen's storage,
/// with a copy of the Box's record, which goes with the Box.
///
/// A row is written only for an archive that was verified. Until its Box is deleted,
/// `deleted_at` is `None` and the archive is not shown: a delete that failed after archiving
/// leaves it for the next delete of the same Box. Such a row is also a Box's capture (#436): the
/// newest snapshot of a running Box's sessions, which the delete's archive replaces in place, so
/// one lifetime of a Box is one archive.
#[model]
pub struct Archive {
    pub id: u64,
    /// The file's name under `archives/` in the Kitchen's storage.
    pub file: String,
    pub machine: String,
    /// The id the Box's record had, its visible ID ([`crate::models::BoxId`]). `None` for an
    /// archive from before IDs were kept.
    pub box_id: Option<u64>,
    /// The Box's launcher.
    pub user_id: u64,
    pub owner: String,
    pub repo: String,
    pub kind: String,
    pub number: Option<u64>,
    pub branch: String,
    pub title: Option<String>,
    pub launched_at: Timestamp,
    /// The link of a Box for a link (#613), copied from its record.
    #[default]
    #[serde(skip)]
    pub link_url: Option<String>,
    /// The size of the compressed file.
    pub bytes: u64,
    /// The tar the Box wrote, as the Box named it and the Kitchen checked it.
    pub tar_sha256: String,
    pub tar_bytes: u64,
    pub deleted_at: Option<Timestamp>,
    /// Whether the archive is for the Box's launcher alone, as the Box was when it was archived
    /// (`BoxRecord::audience`): the Box's record is gone, and its sessions are in here.
    #[default]
    #[serde(skip)]
    pub launcher_alone: bool,
    /// What the Box last said of its session files when a capture fetched them (#436). A capture
    /// whose Box says the same again fetches nothing.
    pub fingerprint: Option<String>,
    /// When a capture last kept a snapshot of a running Box's sessions.
    pub captured_at: Option<Timestamp>,
    /// The Box's Machine went outside the Kitchen, and its last capture is its archive.
    #[default]
    pub lost: bool,
    /// When a listing that worked first lacked the capture's Machine, of the listings in a row
    /// that lacked it. A capture is lost only on two such listings far enough apart.
    #[serde(skip)]
    pub missing_since: Option<Timestamp>,
    /// Why the file could not be read when a newer snapshot was merged into it (#436). Such a
    /// capture is set aside: kept as it is, never removed, and no longer the Box's capture.
    #[serde(skip)]
    pub unreadable: Option<String>,
    /// The session index's version that last read this file, and the file's tar it read.
    #[default]
    #[serde(skip)]
    pub index_version: i64,
    #[serde(skip)]
    pub indexed_sha256: Option<String>,
    /// The index's failed reads of this file in a row, the last one's error, and when the index
    /// tries again. The error stays after the index gives up on the file.
    #[default]
    #[serde(skip)]
    pub index_attempts: i64,
    #[serde(skip)]
    pub index_error: Option<String>,
    #[serde(skip)]
    pub index_retry_at: Option<Timestamp>,
    /// Above 0 while the Kitchen knows a value its stored prompts may hold: a repository secret
    /// stored or changed, or a value given to the Box. The search leaves the archive's prompts
    /// out until the index read them again (`agent_sessions::index::mark_stale`).
    #[default]
    #[serde(skip)]
    pub redaction_stale: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Archive {
    /// Who besides the Box's launcher the archive is for.
    pub fn audience(&self) -> Audience {
        Audience::alone(self.launcher_alone)
    }

    /// Where the file is in the Kitchen's storage.
    pub fn path(&self) -> String {
        Self::path_of(&self.file)
    }

    pub fn path_of(file: &str) -> String {
        format!("archives/{file}")
    }

    /// The repository, `None` for an archive of a Box for a link.
    pub fn repository(&self) -> laravel::Result<Option<Repository>> {
        stored_repository(&self.owner, &self.repo)
    }

    pub fn target(&self) -> laravel::Result<Target> {
        Target::stored(
            &self.owner,
            &self.repo,
            &self.kind,
            self.number,
            self.link_url.as_deref(),
        )
    }
}
