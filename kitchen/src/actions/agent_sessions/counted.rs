//! Sessions for totals. A T3 thread and the Claude Code or Codex session it runs on are two rows
//! of the index and one session (`docs/session-insights.md`, "A session counts once"): the
//! native row has the turns, tokens and cost, the thread's row the title and the modes.

use std::collections::HashMap;

use crate::models::{Agent, AgentSession, Tested, Via};

/// One session, once.
#[derive(Debug, Clone)]
pub struct Counted {
    /// The row whose numbers count: the native one, or a T3 thread's own when the session it runs
    /// on is not among the rows.
    pub session: AgentSession,
    /// The T3 thread merged into it.
    pub thread: Option<AgentSession>,
}

/// The session a row belongs to: the row with the T3 thread that runs on it, or for a thread's
/// row the native session it runs on.
pub async fn of(row: &AgentSession) -> laravel::Result<Counted> {
    let same_archive = AgentSession::query().filter(AgentSession::archive_id.eq(row.archive_id));
    let others = match (row.agent, &row.native_key) {
        (Agent::T3, Some(native)) => {
            same_archive
                .filter(AgentSession::session_key.eq(native.as_str()) & AgentSession::agent.ne(Agent::T3))
                .get()
                .await?
        }
        (Agent::Claude | Agent::Codex, _) => {
            same_archive
                .filter(AgentSession::native_key.eq(row.session_key.as_str()) & AgentSession::agent.eq(Agent::T3))
                .get()
                .await?
        }
        _ => Vec::new(),
    };
    let alone = Counted {
        session: row.clone(),
        thread: None,
    };

    Ok(counted(std::iter::once(row.clone()).chain(others).collect())
        .into_iter()
        .find(|counted| counted.has(row.id))
        .unwrap_or(alone))
}

/// The sessions of `rows`, each T3 thread merged into the session it runs on, in the order of
/// `rows`. Of several threads on one session, the one active last is kept.
pub fn counted(rows: Vec<AgentSession>) -> Vec<Counted> {
    let (threads, natives): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .enumerate()
        .partition(|(_, row)| row.agent == Agent::T3);
    let mut found: Vec<(usize, Counted)> = natives
        .into_iter()
        .map(|(at, session)| (at, Counted { session, thread: None }))
        .collect();
    let of_key: HashMap<(u64, String), usize> = found
        .iter()
        .enumerate()
        .filter(|(_, (_, counted))| matches!(counted.session.agent, Agent::Claude | Agent::Codex))
        .map(|(index, (_, counted))| ((counted.session.archive_id, counted.session.session_key.clone()), index))
        .collect();
    for (at, thread) in threads {
        let native = thread
            .native_key
            .clone()
            .and_then(|key| of_key.get(&(thread.archive_id, key)));
        match native {
            Some(&index) => {
                let merged = &mut found[index].1.thread;
                if merged.as_ref().is_none_or(|other| other.ended_at < thread.ended_at) {
                    *merged = Some(thread);
                }
            }
            None => found.push((
                at,
                Counted {
                    session: thread,
                    thread: None,
                },
            )),
        }
    }
    found.sort_by_key(|(at, _)| *at);

    found.into_iter().map(|(_, counted)| counted).collect()
}

impl Counted {
    /// Whether the row `id` is this session or its thread.
    pub fn has(&self, id: u64) -> bool {
        self.session.id == id || self.thread.as_ref().is_some_and(|thread| thread.id == id)
    }

    /// Whether the session pushed work, or opened or merged a pull request.
    pub fn reached_github(&self) -> bool {
        std::iter::once(&self.session)
            .chain(&self.thread)
            .any(|row| row.pushed_branch || row.pull_opened || row.pull_merged)
    }

    /// The thread's value, else the session's own.
    fn thread_first<T>(&self, value: impl Fn(&AgentSession) -> Option<T>) -> Option<T> {
        self.thread.as_ref().and_then(&value).or_else(|| value(&self.session))
    }

    /// The session's own value, else the thread's.
    fn session_first<T>(&self, value: impl Fn(&AgentSession) -> Option<T>) -> Option<T> {
        value(&self.session).or_else(|| self.thread.as_ref().and_then(&value))
    }

    /// As it is stored: show it through `shown_text`.
    /// The row whose title is shown: the thread's, else the session's own.
    pub fn titled(&self) -> &AgentSession {
        self.thread
            .as_ref()
            .filter(|thread| thread.title.is_some())
            .unwrap_or(&self.session)
    }

    pub fn permission_mode(&self) -> Option<String> {
        self.thread_first(|row| row.permission_mode.clone())
    }

    pub fn plan_mode(&self) -> Option<bool> {
        self.thread_first(|row| row.plan_mode)
    }

    pub fn via(&self) -> Option<Via> {
        self.thread_first(|row| row.via)
    }

    pub fn effort(&self) -> Option<String> {
        self.session_first(|row| row.effort.clone())
    }

    pub fn tested(&self) -> Option<Tested> {
        self.session_first(|row| row.tested)
    }

    pub fn waiting_seconds(&self) -> Option<i64> {
        self.session_first(|row| row.waiting_seconds)
    }

    pub fn interruptions(&self) -> Option<i64> {
        self.session_first(|row| row.interruptions)
    }

    /// Model time plus tool time.
    pub fn working_seconds(&self) -> Option<i64> {
        self.session_first(|row| Some(row.model_seconds? + row.tool_seconds?))
    }
}
