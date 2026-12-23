//! How large each session's context is and what its turns cost (#524), as the index read them
//! from a Box's capture or archive: for the Dashboard's threads, MCP's `box_stats` and
//! `attention`. A T3 thread has no turns of its own: its numbers are those of the Claude Code or
//! Codex session it runs on (`native_key`), a row of the same archive. Nothing here decides who
//! sees what: each caller has found the Box or archive by its own access rule.

use std::collections::HashMap;

use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::agent_sessions::metrics::LARGE_CONTEXT;
use crate::actions::archives;
use crate::models::{Agent, AgentSession, Archive, BoxRecord};

/// The first index version that keeps `large_since_turn`.
const LARGE_SINCE_VERSION: i64 = 8;

/// A session's context and cost per turn. Only a session with turns has one: a thread whose
/// session the index has not read shows nothing, never zeros.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Context {
    pub agent: Agent,
    /// The Claude Code or Codex session's key.
    pub session: String,
    pub turns: i64,
    /// The last turn's context.
    pub context_tokens: i64,
    pub peak_context_tokens: i64,
    /// Since which turn of the index's read the context is large; names one occurrence (#551).
    pub large_since_turn: Option<i64>,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub rebuilds: i64,
    pub last_turn_cost_usd: Option<f64>,
    pub turn_cost_usd: Option<f64>,
    pub over_200k_share: Option<f64>,
    /// When the capture the numbers come from was taken; when the index has not read the newest
    /// capture yet, when it read the one before. Captures run every 15 minutes.
    pub as_of: Timestamp,
    /// The session's last record is a compaction: its last turn was large, but its context is
    /// not any more. No page shows it; [`Context::is_large`] reads it (#551).
    #[serde(skip)]
    pub compacted: bool,
}

impl Context {
    /// More than [`LARGE_CONTEXT`] tokens now: the last turn's, unless a compaction followed it.
    pub fn is_large(&self) -> bool {
        self.context_tokens > LARGE_CONTEXT && !self.compacted
    }

    fn of(session: &AgentSession, archive: &Archive) -> Self {
        let read_current = archive.indexed_sha256.as_deref() == Some(archive.tar_sha256.as_str());
        let taken = archive.captured_at.or(archive.deleted_at);
        Self {
            agent: session.agent,
            session: session.session_key.clone(),
            turns: session.turns,
            context_tokens: session.context_tokens,
            peak_context_tokens: session.peak_context_tokens,
            large_since_turn: session.large_since_turn,
            // The index's run of large turns ends at a compaction, so a large last turn without
            // one was compacted since. An index from before version 8 kept no run at all.
            compacted: archive.index_version >= LARGE_SINCE_VERSION
                && session.context_tokens > LARGE_CONTEXT
                && session.large_since_turn.is_none(),
            cache_read_tokens: session.cache_read_tokens,
            cache_write_tokens: session.cache_write_tokens,
            rebuilds: session.rebuilds,
            last_turn_cost_usd: session.last_turn_cost_usd,
            turn_cost_usd: session.turn_cost_usd,
            over_200k_share: session.over_200k_share,
            as_of: match taken {
                Some(taken) if read_current => taken,
                _ => session.indexed_at,
            },
        }
    }
}

/// A session of an archive with its context, and the T3 thread that runs on it, if any.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionContext {
    pub thread: Option<String>,
    #[serde(flatten)]
    pub context: Context,
}

/// Every Claude Code and Codex session of the archive that has turns, subagents left out, the
/// one active last first, each with a T3 thread that runs on it.
pub async fn of_archive(archive: &Archive) -> laravel::Result<Vec<SessionContext>> {
    let sessions = sessions_of(archive).await?;
    let threads: HashMap<&str, &str> = sessions
        .iter()
        .filter(|session| session.agent == Agent::T3)
        .filter_map(|thread| Some((thread.native_key.as_deref()?, thread.session_key.as_str())))
        .collect();
    let mut found: Vec<&AgentSession> = sessions
        .iter()
        .filter(|session| has_turns(session) && session.parent_key.is_none())
        .collect();
    found.sort_by_key(|session| std::cmp::Reverse(session.ended_at.or(session.started_at)));

    Ok(found
        .into_iter()
        .map(|session| SessionContext {
            thread: threads.get(session.session_key.as_str()).map(|&id| id.to_owned()),
            context: Context::of(session, archive),
        })
        .collect())
}

/// The context of each T3 thread of a running Box, by thread ID, from the index of its capture.
pub async fn of_threads(record: &BoxRecord) -> laravel::Result<HashMap<String, Context>> {
    let Some(capture) = archives::capture_of(record).await? else {
        return Ok(HashMap::new());
    };
    let sessions = sessions_of(&capture).await?;
    let natives: HashMap<&str, &AgentSession> = sessions
        .iter()
        // A Claude Code subagent has no context a person could hand off.
        .filter(|session| has_turns(session) && !(session.agent == Agent::Claude && session.parent_key.is_some()))
        .map(|session| (session.session_key.as_str(), session))
        .collect();

    Ok(sessions
        .iter()
        .filter(|session| session.agent == Agent::T3)
        .filter_map(|thread| {
            let native = natives.get(thread.native_key.as_deref()?)?;
            Some((thread.session_key.clone(), Context::of(native, &capture)))
        })
        .collect())
}

async fn sessions_of(archive: &Archive) -> laravel::Result<Vec<AgentSession>> {
    AgentSession::query()
        .filter(AgentSession::archive_id.eq(archive.id))
        .get()
        .await
}

fn has_turns(session: &AgentSession) -> bool {
    matches!(session.agent, Agent::Claude | Agent::Codex) && session.turns > 0
}
