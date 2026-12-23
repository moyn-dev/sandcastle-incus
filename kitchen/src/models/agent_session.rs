use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::launch::LaunchTarget;

/// One agent session found in an archive or a capture, indexed so the Statistics page can list,
/// filter and search the sessions of every Box (#436). Every text in it was redacted before it
/// was stored, and is redacted again when it is shown. Re-indexing replaces what the index derives
/// from the transcript and keeps what a person wrote: `rating`, `notes` and the `evaluation`.
#[model(table = "agent_sessions")]
pub struct AgentSession {
    pub id: u64,
    pub archive_id: u64,
    pub box_id: Option<u64>,
    pub machine: String,
    pub owner: String,
    pub repo: String,
    /// `issues`, `pull` or `repo`, as the Box's record says.
    pub target_kind: String,
    pub target_number: Option<u64>,
    /// The Box's launcher.
    pub user_id: u64,
    pub agent: Agent,
    /// The agent's own id of the session: Claude Code's and Codex's session id, T3's thread id.
    pub session_key: String,
    /// The session this one is a subagent of.
    pub parent_key: Option<String>,
    pub title: Option<String>,
    /// JSON: the models the session used, in the order it used them.
    #[default]
    pub models: String,
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    #[default]
    pub duration_seconds: i64,
    #[default]
    pub prompts: i64,
    #[default]
    pub tool_calls: i64,
    #[default]
    pub tool_errors: i64,
    #[default]
    pub retries: i64,
    #[default]
    pub input_tokens: i64,
    #[default]
    pub output_tokens: i64,
    /// Only when the agent said what the session cost.
    pub cost_usd: Option<f64>,
    #[default]
    pub errors: i64,
    #[default]
    pub commits: i64,
    #[default]
    pub pushed_branch: bool,
    #[default]
    pub pull_opened: bool,
    #[default]
    pub pull_merged: bool,
    pub first_commit_seconds: Option<i64>,
    pub pull_seconds: Option<i64>,
    /// Where the transcript is: the file's path inside the archive, or T3's thread id.
    pub member: String,
    /// 1 to 5, set by a person.
    pub rating: Option<i64>,
    pub notes: Option<String>,
    pub rated_by: Option<u64>,
    pub rated_at: Option<Timestamp>,
    /// JSON: `agent_sessions::evaluation::Evaluation`, from the model, asked for by a person.
    pub evaluation: Option<String>,
    /// The evaluation's `goal_reached`, kept apart so the list can filter by it. `None` when the
    /// model could not tell.
    pub verdict: Option<Verdict>,
    pub evaluated_at: Option<Timestamp>,
    pub indexed_at: Timestamp,
    /// Model calls (#524). Codex writes no cache, so its sessions have no cache writes and no
    /// rebuilds; agy's and T3's rows have no turns.
    #[default]
    pub turns: i64,
    /// The last turn's context: the tokens it sent, cached or not.
    #[default]
    pub context_tokens: i64,
    #[default]
    pub peak_context_tokens: i64,
    /// Since which turn the context is large without a break (#551), `None` while it is not.
    pub large_since_turn: Option<i64>,
    #[default]
    pub cache_read_tokens: i64,
    #[default]
    pub cache_write_tokens: i64,
    /// How many [`AgentSessionRebuild`]s the session has.
    #[default]
    pub rebuilds: i64,
    /// From the list prices (`agent_sessions::pricing`), `None` without a priced turn.
    pub last_turn_cost_usd: Option<f64>,
    pub turn_cost_usd: Option<f64>,
    /// The share of the cost spent on turns with a context over 200,000 tokens.
    pub over_200k_share: Option<f64>,
    /// For a T3 thread: the session key of its active Claude Code or Codex session.
    pub native_key: Option<String>,
    /// What happened in the session (`agent_sessions::insights`), `None` for what its agent does
    /// not record. `via` and `loops` are `None` only until the index reads the archive again.
    pub via: Option<Via>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub plan_mode: Option<bool>,
    pub cli_version: Option<String>,
    pub model_seconds: Option<i64>,
    pub tool_seconds: Option<i64>,
    pub waiting_seconds: Option<i64>,
    pub interruptions: Option<i64>,
    pub tested: Option<Tested>,
    pub loops: Option<i64>,
}

impl AgentSession {
    pub fn target(&self) -> laravel::Result<LaunchTarget> {
        let repository = format!("{}/{}", self.owner, self.repo).parse()?;
        Ok(LaunchTarget::from_words(
            repository,
            &self.target_kind,
            self.target_number,
        )?)
    }

    pub fn model_names(&self) -> Vec<String> {
        serde_json::from_str(&self.models).unwrap_or_default()
    }
}

/// The agent that wrote a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Agent {
    Claude,
    Codex,
    T3,
    /// Antigravity's CLI.
    Agy,
}

impl Agent {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::T3, Self::Agy];

    pub fn word(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::T3 => "t3",
            Self::Agy => "agy",
        }
    }

    pub fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|agent| agent.word() == word)
    }
}

/// Whether a session ran in T3 or in the agent's own CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    T3,
    Direct,
}

/// The last test run after a session's last edit. `Ran`: a runner certainly ran, and the record does
/// not prove how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Tested {
    Passed,
    Failed,
    Ran,
    NotRun,
}

/// Whether an evaluated session reached its goal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Yes,
    Partly,
    No,
}

impl Verdict {
    pub const ALL: [Self; 3] = [Self::Yes, Self::Partly, Self::No];

    pub fn word(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::Partly => "partly",
            Self::No => "no",
        }
    }

    pub fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|verdict| verdict.word() == word)
    }
}

/// A person's prompt of an indexed session, in order, redacted before it was stored.
#[model(table = "agent_session_prompts")]
pub struct AgentSessionPrompt {
    pub id: u64,
    pub agent_session_id: u64,
    pub ordinal: i64,
    pub at: Option<Timestamp>,
    pub text: String,
}

/// A turn of an indexed session that built the cache again (#524), replaced whenever the session
/// is read again.
#[model(table = "agent_session_rebuilds")]
pub struct AgentSessionRebuild {
    pub id: u64,
    pub agent_session_id: u64,
    pub at: Option<Timestamp>,
    pub context_tokens: i64,
    pub cache_write_tokens: i64,
    pub seconds_since_previous: Option<i64>,
}

/// What only a session's page shows of what happened in it: one JSON document, whose shape is
/// `agent_sessions::insights::Insight`. Replaced whenever the session is read again.
#[model(table = "agent_session_insights")]
pub struct AgentSessionInsight {
    pub id: u64,
    pub agent_session_id: u64,
    pub document: String,
}

/// How often an indexed session called one tool, or commands that start with the same words, and
/// how often that failed. Replaced whenever the session is read again.
#[model(table = "agent_session_calls")]
pub struct AgentSessionCall {
    pub id: u64,
    pub agent_session_id: u64,
    /// The tool's name, or a command's first words (`calls::call_name`), redacted. Never a whole
    /// command line.
    pub name: String,
    pub calls: i64,
    pub failures: i64,
}
