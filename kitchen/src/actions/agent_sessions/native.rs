//! The agents that write their sessions to files in a Box's home directory, one row each (#468).
//! Where the files are, which files are sessions and how a session's id comes from its file name
//! are said here once; the live listing and read (`sessions`), the archive's reader
//! (`archives`), what a Box packs and fingerprints (`box_tar`) and the index all derive from
//! [`NATIVE`]. T3 is not one of them: its threads are rows of one database, read on their own.

use crate::actions::redact::Redactor;
use crate::actions::transcript::{self, Entry, Session};
use crate::models::Agent;

use super::{agy, codex};

/// How an agent keeps one session.
#[derive(Debug, Clone, Copy)]
pub enum Store {
    /// A file of JSON lines, appended to; read by byte, a whole line a record.
    Lines(fn(&str) -> Vec<Entry>),
    /// A SQLite database of steps, read by row (`agy`).
    Steps,
}

/// One agent's sessions in a home directory.
#[derive(Debug, Clone, Copy)]
pub struct Native {
    pub agent: Agent,
    /// The directory under the home directory, with a slash at its end.
    pub root: &'static str,
    /// A session's file name is this, then its id, then [`suffix`](Self::suffix).
    pub prefix: &'static str,
    pub suffix: &'static str,
    /// Whether sessions are in directories below the root too.
    pub nested: bool,
    pub store: Store,
}

pub const NATIVE: [Native; 3] = [
    Native {
        agent: Agent::Claude,
        root: ".claude/projects/",
        prefix: "",
        suffix: ".jsonl",
        nested: true,
        store: Store::Lines(transcript::entries),
    },
    Native {
        agent: Agent::Codex,
        root: codex::SESSIONS,
        prefix: "rollout-",
        suffix: ".jsonl",
        nested: true,
        store: Store::Lines(codex::entries),
    },
    Native {
        agent: Agent::Agy,
        root: ".gemini/antigravity-cli/conversations/",
        prefix: "",
        suffix: ".db",
        nested: false,
        store: Store::Steps,
    },
];

impl Store {
    pub fn is_lines(&self) -> bool {
        matches!(self, Self::Lines(_))
    }
}

impl Native {
    pub fn of(agent: Agent) -> Option<&'static Self> {
        NATIVE.iter().find(|native| native.agent == agent)
    }

    /// The native agent whose session the archive's file `path` is, with the path under its root.
    pub fn at(path: &str) -> Option<(&'static Self, &str)> {
        NATIVE.iter().find_map(|native| {
            let under = path.strip_prefix(native.root)?;
            native.id(under).map(|_| (native, under))
        })
    }

    /// The session id of the file at `under`, its path under the root; `None` for a file that is
    /// no session.
    pub fn id<'a>(&self, under: &'a str) -> Option<&'a str> {
        if !self.nested && under.contains('/') {
            return None;
        }
        let name = under.rsplit('/').next()?;
        let id = name.strip_prefix(self.prefix)?.strip_suffix(self.suffix)?;
        (!id.is_empty()).then_some(name.strip_suffix(self.suffix)?)
    }

    /// The root without its slash, as a shell names the directory.
    pub fn directory(&self) -> &'static str {
        self.root.trim_end_matches('/')
    }

    /// What `find -name` matches.
    pub fn pattern(&self) -> String {
        format!("{}*{}", self.prefix, self.suffix)
    }

    /// The entries of one record, redacted by `known`. A line is redacted before it is parsed,
    /// because a parser clips long texts and a clipped token loses its shape; a step's texts are
    /// inside protobuf, so they are redacted once read out, whole.
    pub fn entries(&self, known: &Redactor, record: &str) -> Vec<Entry> {
        match self.store {
            Store::Lines(parse) => known.entries_with(record, parse),
            Store::Steps => match agy::Step::of_line(record) {
                Some(agy::Line::Step(step)) => known.read_entries(agy::step_entries(&step)),
                _ => Vec::new(),
            },
        }
    }
}

/// The session of the agent's file at `under`, its path under the agent's root, or `None` for a
/// file that is no session. Only Claude Code's sessions have subagents, in files of their own.
pub fn session(native: &Native, under: &str, bytes: u64, modified: u64) -> Option<Session> {
    if native.agent == Agent::Claude {
        return Session::at(under, bytes, modified);
    }

    Some(Session {
        path: under.to_owned(),
        id: native.id(under)?.to_owned(),
        bytes,
        modified,
        parent: None,
    })
}

/// The sessions of every agent newest first, each followed by its subagents, flagged, as
/// `transcript::tree` orders Claude Code's.
pub fn tree(found: Vec<(Agent, Session)>) -> Vec<(Agent, Session, bool)> {
    let (claude, others): (Vec<_>, Vec<_>) = found.into_iter().partition(|(agent, _)| *agent == Agent::Claude);
    let mut groups: Vec<Vec<(Agent, Session, bool)>> = Vec::new();
    for (session, subagent) in transcript::tree(claude.into_iter().map(|(_, session)| session).collect()) {
        let under_last = subagent
            && groups
                .last()
                .and_then(|group| group.first())
                .is_some_and(|(_, top, _)| session.parent.as_deref() == Some(top.id.as_str()));
        match groups.last_mut() {
            Some(group) if under_last => group.push((Agent::Claude, session, true)),
            _ => groups.push(vec![(Agent::Claude, session, subagent)]),
        }
    }
    groups.extend(others.into_iter().map(|(agent, session)| vec![(agent, session, false)]));
    groups.sort_by(|a, b| b[0].1.modified.cmp(&a[0].1.modified));

    groups.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_agent_names_its_sessions_by_their_files() {
        let id = |path| Native::at(path).map(|(native, under)| (native.agent, native.id(under).unwrap()));

        assert_eq!(id(".claude/projects/-work/s-1.jsonl"), Some((Agent::Claude, "s-1")));
        assert_eq!(
            id(".claude/projects/-work/s-1/subagents/agent-a1.jsonl"),
            Some((Agent::Claude, "agent-a1"))
        );
        assert_eq!(
            id(".codex/sessions/2026/12/16/rollout-2026-12-16T19-35-36-01a2.jsonl"),
            Some((Agent::Codex, "rollout-2026-12-16T19-35-36-01a2"))
        );
        assert_eq!(id(".codex/sessions/2026/12/16/history.jsonl"), None);
        assert_eq!(
            id(".gemini/antigravity-cli/conversations/6b83cb4a.db"),
            Some((Agent::Agy, "6b83cb4a"))
        );
        assert_eq!(id(".gemini/antigravity-cli/conversations/6b83cb4a.db-wal"), None);
        assert_eq!(id(".gemini/antigravity-cli/conversations/old/6b83cb4a.db"), None);
        assert_eq!(id(".t3/userdata/statev2.sqlite"), None);
    }
}
