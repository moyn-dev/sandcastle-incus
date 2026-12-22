//! Sessions for totals. A T3 thread and the Claude Code or Codex session it runs on are two rows
//! of the index and one session (`docs/session-insights.md`, "A session counts once"): the
//! native row has the turns, tokens and cost, the thread's row the title and the modes.

use std::collections::{HashMap, HashSet};

use super::pricing;
use crate::models::{Agent, AgentSession, Tested, Via};

/// One session, once.
#[derive(Debug, Clone)]
pub struct Counted {
    /// The row whose numbers count: the native one, or a T3 thread's own when the session it runs
    /// on is not among the rows.
    pub session: AgentSession,
    /// The T3 thread merged into it.
    pub thread: Option<AgentSession>,
    /// The keys of every T3 thread that ran on it, by which a child thread names its parent.
    pub thread_keys: Vec<String>,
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
        thread_keys: Vec::new(),
    };

    Ok(counted(std::iter::once(row.clone()).chain(others).collect())
        .into_iter()
        .find(|counted| counted.has(row.id))
        .unwrap_or(alone))
}

/// The sessions of `rows`, each T3 thread merged into the session it runs on, in the order of
/// `rows`. Of several threads on one session, the one active last is kept. A thread that only shows
/// a subagent whose own file is among the rows is that subagent's.
pub fn counted(rows: Vec<AgentSession>) -> Vec<Counted> {
    let (threads, natives): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .enumerate()
        .partition(|(_, row)| row.agent == Agent::T3);
    let mut found: Vec<(usize, Counted)> = natives
        .into_iter()
        .map(|(at, session)| {
            (
                at,
                Counted {
                    session,
                    thread: None,
                    thread_keys: Vec::new(),
                },
            )
        })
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
                found[index].1.thread_keys.push(thread.session_key.clone());
                let merged = &mut found[index].1.thread;
                if merged.as_ref().is_none_or(|other| other.ended_at < thread.ended_at) {
                    *merged = Some(thread);
                }
            }
            None => found.push((
                at,
                Counted {
                    thread_keys: vec![thread.session_key.clone()],
                    session: thread,
                    thread: None,
                },
            )),
        }
    }
    leave_out_shown_subagents(&mut found);
    found.sort_by_key(|(at, _)| *at);

    found.into_iter().map(|(_, counted)| counted).collect()
}

/// How T3 names the thread it makes for a subagent that an agent started with its own tool.
const SUBAGENT_THREAD: &str = "thread:subagent:";

/// Takes out each thread that shows a subagent of an agent without naming it, when the session its
/// parent runs on has subagents' files of its own: the same work is in them. Its child threads then
/// belong to its parent.
fn leave_out_shown_subagents(found: &mut Vec<(usize, Counted)>) {
    let with_subagents: HashSet<(u64, String)> = found
        .iter()
        .filter(|(_, counted)| counted.session.agent != Agent::T3)
        .filter_map(|(_, counted)| Some((counted.session.archive_id, counted.session.parent_key.clone()?)))
        .collect();
    // By each thread, the native session it runs on, or its parent does.
    let mut runs_on: HashMap<(u64, String), usize> = HashMap::new();
    for (at, (_, counted)) in found.iter().enumerate() {
        if counted.session.agent != Agent::T3 {
            let archive = counted.session.archive_id;
            runs_on.extend(counted.thread_keys.iter().map(|key| ((archive, key.clone()), at)));
        }
    }
    let mut shown: HashSet<usize> = HashSet::new();
    // Once more for each level of subagents of subagents.
    loop {
        let before = shown.len();
        for at in 0..found.len() {
            let row = &found[at].1.session;
            let unnamed =
                row.agent == Agent::T3 && row.native_key.is_none() && row.session_key.starts_with(SUBAGENT_THREAD);
            if !unnamed || shown.contains(&at) {
                continue;
            }
            let of_parent = row.parent_key.clone().map(|parent| (row.archive_id, parent));
            let Some(&native) = of_parent.and_then(|parent| runs_on.get(&parent)) else {
                continue;
            };
            let session = &found[native].1.session;
            if with_subagents.contains(&(session.archive_id, session.session_key.clone())) {
                let key = row.session_key.clone();
                runs_on.insert((row.archive_id, key.clone()), native);
                found[native].1.thread_keys.push(key);
                shown.insert(at);
            }
        }
        if shown.len() == before {
            break;
        }
    }
    let mut at = 0;
    found.retain(|_| {
        at += 1;
        !shown.contains(&(at - 1))
    });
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

    /// The row whose title is the session's: the thread's, when it has one. Show it through
    /// `shown_title`.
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

    /// Runs of one call failing with one error. `None` until the index reads the archive again.
    pub fn loops(&self) -> Option<i64> {
        self.session_first(|row| row.loops)
    }

    /// What the session cost: what its agent said, else its turns at list prices. `None` when one
    /// of its models has no price.
    pub fn cost_usd(&self) -> Option<f64> {
        self.session.cost_usd.or_else(|| {
            let priced = self
                .session
                .model_names()
                .iter()
                .all(|model| pricing::of(model).is_some());

            priced.then(|| Some(self.session.turn_cost_usd? * self.session.turns as f64))?
        })
    }

    /// Whether the agent did anything: one that was only opened says nothing of a mode or a cost.
    pub fn worked(&self) -> bool {
        let row = &self.session;

        row.turns > 0
            || row.tool_calls > 0
            || row.input_tokens + row.output_tokens > 0
            // T3 keeps neither turns nor tokens.
            || (row.agent == Agent::T3 && row.prompts > 0)
    }
}
