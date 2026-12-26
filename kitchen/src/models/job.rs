use laravel::db;
use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::boxes::Audience;
use crate::actions::github::{GitRef, Repository};
use crate::actions::launch::stored_repository;

/// One piece of background work on a Box: a launch, a delete or a stop, or a bake of a Repository
/// image. Not the queue's job: that is
/// the envelope a `Job` runs in, and it is gone when the work ends. This record stays.
///
/// At most one unfinished job exists per Machine name; a unique index enforces it. Start one
/// with `actions::jobs::start`.
#[model(table = "box_jobs")]
pub struct Job {
    pub id: u64,
    pub kind: JobKind,
    /// The Box's name. A job outlives its Box's record, so it names the Box and its repository
    /// itself.
    pub machine: String,
    /// The id of the Box's record ([`BoxId`]), so the job shows the ID its Box had. `None` for a
    /// bake, and for a job from before IDs were kept.
    ///
    /// [`BoxId`]: crate::models::BoxId
    pub box_id: Option<u64>,
    /// Who started the job.
    pub user_id: u64,
    pub owner: String,
    pub repo: String,
    pub state: JobState,
    /// The exit code of the Box's scripts, when they ran to an end.
    pub exit: Option<i64>,
    /// Why the job failed, in a sentence for the page. Never output of a tool.
    pub failure: Option<String>,
    pub started_at: Option<Timestamp>,
    /// When the queue worker began the job's latest attempt. `started_at` is the first one's.
    pub attempt_started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    /// The build job a Launch waits for, without a queue worker, while its Dockerfile image is
    /// built (#472). `None` while the Launch runs, and for every other job.
    pub waits_for: Option<u64>,
    /// Whether the job and its log are for its Box's launcher alone (`Job::audience`). Set when
    /// the job starts for such a Box, and by the Launch that reads the Box's first ask for a
    /// sibling repository. It stays when the Box's record is gone.
    #[default]
    #[serde(skip)]
    pub launcher_alone: bool,
    /// Whether a writer of the repository launched the Box with this job, and the Launch got
    /// as far as its pairing. The daily bake goes by it (#395).
    #[default]
    #[serde(skip)]
    pub by_writer: bool,
    /// What a Keep job keeps into (ADR-0008, decision 24): GitHub's id of the repository and the
    /// lower-case `owner/name` GitHub answered, for the card. `None` for every other job.
    #[serde(skip)]
    pub kept_repository_id: Option<u64>,
    #[serde(skip)]
    pub kept_repository: Option<String>,
    /// The refs a Keep job pushes, written once the bundle is verified and before the push.
    #[serde(skip)]
    pub kept_refs: Option<KeptRefs>,
    /// Whether a Workstation's MCP access started the job (ADR-0009, decision 19), and which.
    /// `workstation_id` falls to `None` when that Workstation is removed; the job then fails.
    #[default]
    #[serde(skip)]
    pub via_workstation: bool,
    #[serde(skip)]
    pub workstation_id: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Launch,
    Delete,
    Stop,
    /// A bake of a Repository image (#395). Its `machine` is the bake Machine
    /// (`repository_image::bake_machine`), a name no Box can have.
    Bake,
    /// An explicit rebuild of a repository's Dockerfile image (#472). Its `machine` is
    /// `launch::rebuild_machine`'s, a name no Box can have.
    Rebuild,
    /// A build of a repository's Dockerfile image that a Launch missed (#472). It shares its
    /// `machine` with a rebuild, so a repository has one build or rebuild at a time, and the
    /// Launches that miss meanwhile wait for it.
    Build,
    /// Keep this (#613, ADR-0008 decisions 21 to 28): a Link Box's committed history pushed to
    /// an empty private repository its launcher made.
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Recorded and waiting for the queue worker.
    Queued,
    Running,
    Done,
    Failed,
}

impl JobState {
    pub const UNFINISHED: [Self; 2] = [Self::Queued, Self::Running];

    pub fn is_unfinished(self) -> bool {
        Self::UNFINISHED.contains(&self)
    }
}

impl Job {
    /// Who besides its Box's launcher the job and its log are for.
    pub fn audience(&self) -> Audience {
        Audience::alone(self.launcher_alone)
    }

    /// The repository, `None` for a job of a Box for a link.
    pub fn repository(&self) -> laravel::Result<Option<Repository>> {
        stored_repository(&self.owner, &self.repo)
    }
}

/// The refs a Keep job pushes, each with its object id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, db::Json)]
pub struct KeptRefs(pub Vec<GitRef>);

/// A phase of a job's log: `== 4. box` and how it ended.
#[model]
pub struct JobPhase {
    pub id: u64,
    pub job_id: u64,
    pub number: u32,
    pub name: String,
    /// `None` while the phase runs, and for good when the job was interrupted in it.
    pub outcome: Option<PhaseOutcome>,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum PhaseOutcome {
    Done,
    /// What the phase sets up was there and is unchanged.
    Already,
    /// Nothing was asked of the phase.
    Skipped,
    Failed,
}

/// One line of a job's log. A line outside every phase has no `job_phase_id`.
#[model]
pub struct JobLine {
    pub id: u64,
    pub job_id: u64,
    pub job_phase_id: Option<u64>,
    pub text: String,
}
