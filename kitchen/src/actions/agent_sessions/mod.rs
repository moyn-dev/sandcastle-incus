//! The sessions explorer (#436): every agent session that ran in a Box, from Claude Code, Codex,
//! agy (#468) and T3, read from the Box's archive or capture, indexed in the Kitchen's database, listed,
//! searched, read in full, rated, evaluated and exported from the Statistics page.
//!
//! Each agent's files are read into one model, [`Parsed`]: the session's identity and the
//! [`Event`]s that count. [`metrics::of`] turns the events into the numbers the index keeps, with
//! no file, Box or database. `actions::transcript` (#265) is not changed: what a page shows of a
//! Codex or T3 session is built here as the same [`Entry`](crate::actions::transcript::Entry).

pub mod agy;
pub mod calls;
pub mod claude;
pub mod codex;
pub mod commands;
pub mod context;
pub mod counted;
pub mod detail;
pub mod edits;
pub mod evaluation;
pub mod evidence;
pub mod explorer;
pub mod index;
pub mod insights;
pub mod metrics;
pub mod native;
pub mod page;
pub mod pricing;
pub mod runners;
pub mod shell;
pub mod t3;
pub mod tools;

use laravel::time::Timestamp;
use serde_json::Value;

use crate::actions::redact::Redactor;
use crate::models::{Agent, AgentSession};
use commands::Outcome;
use tools::{Output, ToolKind};

/// One session as its agent wrote it, reduced to what the index keeps.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub agent: Agent,
    /// The agent's own id of the session.
    pub key: String,
    /// The session this one is a subagent of.
    pub parent_key: Option<String>,
    /// Where the transcript is: the file's path in the archive, or T3's thread id.
    pub member: String,
    pub title: Option<String>,
    pub events: Vec<Event>,
    /// For a T3 thread: the session key of its active Claude Code or Codex session.
    pub native_key: Option<String>,
    /// For a T3 thread: every session it ran on, the active one among them.
    pub ran_on: Vec<String>,
    /// The directory the agent started in, when its record says so.
    pub directory: Option<String>,
    pub signals: Signals,
}

/// What this session's record tells at all. A fact whose signal is missing is unknown, not zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Signals {
    /// A record's time says when a call started and when it ended.
    pub spans: bool,
    /// The agent says when its turn ends.
    pub turn_ends: bool,
    /// A turn a person cut off leaves a record.
    pub interruptions: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub at: Option<Timestamp>,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    /// What a person sent.
    Prompt(String),
    /// A reply or a thought of the agent: its time, and the characters of a reply (a thought has
    /// none: it does not stay in the context).
    Said {
        chars: i64,
    },
    /// A tool call, with its input as one line: a command, a path or the input's JSON.
    Tool {
        id: String,
        name: String,
        input: String,
        kind: ToolKind,
        /// Characters of the whole input, which `input` may show only a part of.
        chars: i64,
        /// Two calls with one identity are the same call again ([`tools::identity`]).
        identity: u64,
        /// What the call does once it succeeded.
        outcomes: Vec<Outcome>,
        /// The files an edit names.
        files: Vec<String>,
    },
    /// The end of the tool call or question `id`.
    Result {
        id: String,
        /// Why the call failed, as [`tools::failure`] compares it; `None` when it did not. Not
        /// redacted: never store it.
        error: Option<String>,
        output: Output,
    },
    /// The end of a command whose [`Result`](Self::Result) came while it still ran.
    Finished {
        id: String,
        output: Output,
    },
    /// The agent waits for a person's answer, which is the `Result` of this id. A tool that asks
    /// is a `Tool` of [`ToolKind::Question`] instead.
    Question {
        id: String,
    },
    /// The agent's turn is over.
    TurnEnd,
    /// A person cut the agent's turn off.
    Interrupted,
    /// The context was replaced by a summary of it.
    Compaction,
    /// What the agent ran with from here on, in its own words.
    Effort(String),
    Permission(String),
    Plan(bool),
    Version(String),
    /// Tokens the agent used, already counted once per model call.
    Usage {
        input: i64,
        output: i64,
    },
    Model(String),
    /// One model call, once, with what it sent and what it cost.
    Turn(Turn),
    /// What the whole session cost so far, as the agent said.
    Cost(f64),
    /// The agent or its API failed.
    Error,
    /// The agent says it opened a pull request.
    PullRequest,
}

/// One model call (#524): the tokens it sent, by how the cache treated them, and what it wrote.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Turn {
    pub model: Option<String>,
    /// Input tokens the cache neither read nor wrote.
    pub input: i64,
    pub cache_read: i64,
    /// Written to the cache for five minutes; all of a write whose split is not in the record.
    pub cache_write_5m: i64,
    pub cache_write_1h: i64,
    pub output: i64,
}

impl Turn {
    /// The tokens the call sent: its context.
    pub fn context(&self) -> i64 {
        self.input + self.cache_read + self.cache_write()
    }

    pub fn cache_write(&self) -> i64 {
        self.cache_write_5m + self.cache_write_1h
    }
}

impl Event {
    pub fn new(at: Option<Timestamp>, what: What) -> Self {
        Self { at, what }
    }
}

impl What {
    /// A tool call, with its input as one line and in full.
    pub fn tool(id: &str, name: &str, shown: String, whole: &Value) -> Self {
        let kind = ToolKind::of(name, &shown);

        Self::Tool {
            id: id.to_owned(),
            name: name.to_owned(),
            chars: tools::chars(&tools::json_text(whole)),
            identity: tools::identity(name, &kind, &shown, whole),
            outcomes: tools::outcomes(name, &kind, whole),
            files: match &kind {
                ToolKind::Edit => edits::files(whole),
                ToolKind::Shell(line) if line.patches => edits::files(&Value::String(shown.clone())),
                _ => Vec::new(),
            },
            kind,
            input: shown,
        }
    }

    /// The call as one made in `directory`, which its record names beside it.
    pub fn made_in(mut self, directory: Option<&str>) -> Self {
        if let Self::Tool { kind, files, .. } = &mut self {
            for file in files {
                *file = edits::resolved(file, directory);
            }
            if let ToolKind::Shell(line) = kind {
                line.directory = directory.map(str::to_owned);
            }
        }

        self
    }

    /// The end of a call that did not end by itself: interrupted or cancelled. It neither failed nor
    /// succeeded.
    pub fn stopped(id: &str, text: &str) -> Self {
        Self::Result {
            id: id.to_owned(),
            error: None,
            output: Output {
                stopped: true,
                ..Output::of(false, None, text)
            },
        }
    }

    /// The end of a call, from the text it gave and the exit code its record has beside it.
    pub fn result(id: &str, failed: bool, exit: Option<i64>, text: &str) -> Self {
        Self::Result {
            id: id.to_owned(),
            error: failed.then(|| tools::failure(text)),
            output: Output::of(failed, exit, text),
        }
    }
}

/// Notes a value that changed since it was last seen.
pub fn changed(seen: &mut Option<String>, value: &str) -> bool {
    if value.is_empty() || seen.as_deref() == Some(value) {
        return false;
    }
    *seen = Some(value.to_owned());

    true
}

/// The time of a record, as RFC 3339 text.
pub fn time(text: Option<&str>) -> Option<Timestamp> {
    text?.parse().ok()
}

/// A tool's input as one line: the first of the fields a person reads it by, else its JSON.
pub fn tool_input(input: Option<&Value>) -> String {
    const SUMMARY: [&str; 8] = [
        "command",
        "cmd",
        "file_path",
        "pattern",
        "url",
        "query",
        "description",
        "prompt",
    ];
    let Some(Value::Object(fields)) = input else {
        return match input {
            Some(Value::String(text)) => text.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
        };
    };
    for name in SUMMARY {
        match fields.get(name) {
            Some(Value::String(text)) if !text.trim().is_empty() => return text.clone(),
            Some(Value::Array(parts)) if !parts.is_empty() => {
                return parts
                    .iter()
                    .map(|part| part.as_str().map_or_else(|| part.to_string(), str::to_owned))
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            _ => {}
        }
    }

    Value::Object(fields.clone()).to_string()
}

/// The first line of a text with something on it, whole: a cut one is not redacted safely.
pub fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

/// How much of a title is shown.
pub const TITLE_CHARS: usize = 200;

/// The most characters a stored text of an insight or a title has.
const STORED_CHARS: usize = 100_000;

/// `text` as it is stored: redacted and never cut. A value the Kitchen learns later is found in a
/// stored text only when all of it is there, so what is too long is left out as a whole, and a
/// text is cut only when it is shown ([`shown_text`]).
pub fn stored_text(known: &Redactor, text: &str) -> String {
    let text = known.text(text);
    match text.chars().count() {
        count if count > STORED_CHARS => format!("[{count} characters]"),
        _ => text,
    }
}

/// A stored text as a page shows it: redacted again, then cut.
pub fn shown_text(known: &Redactor, text: &str, limit: usize) -> String {
    known.text(text).chars().take(limit).collect()
}

/// A session's title as it is shown.
pub fn shown_title(session: &AgentSession, known: &Redactor) -> Option<String> {
    session
        .title
        .as_deref()
        .map(|title| shown_text(known, title, TITLE_CHARS))
}
