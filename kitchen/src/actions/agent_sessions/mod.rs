//! The sessions explorer (#436): every agent session that ran in a Box, from Claude Code, Codex,
//! agy (#468) and T3, read from the Box's archive or capture, indexed in the Kitchen's database, listed,
//! searched, read in full, rated, evaluated and exported from the Statistics page.
//!
//! Each agent's files are read into one model, [`Parsed`]: the session's identity and the
//! [`Event`]s that count. [`metrics::of`] turns the events into the numbers the index keeps, with
//! no file, Box or database. `actions::transcript` (#265) is not changed: what a page shows of a
//! Codex or T3 session is built here as the same [`Entry`](crate::actions::transcript::Entry).

pub mod agy;
pub mod claude;
pub mod codex;
pub mod context;
pub mod detail;
pub mod evaluation;
pub mod explorer;
pub mod index;
pub mod metrics;
pub mod native;
pub mod pricing;
pub mod t3;

use laravel::time::Timestamp;
use serde_json::Value;

use crate::models::Agent;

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
    /// A reply or a thought of the agent: only its time counts.
    Said,
    /// A tool call, with its input as one line: a command, a path or the input's JSON.
    Tool {
        id: String,
        name: String,
        input: String,
    },
    /// The end of the tool call `id`.
    Result {
        id: String,
        error: bool,
    },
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

/// The first line of a text with something on it, at most `limit` characters.
pub fn first_line(text: &str, limit: usize) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;

    Some(line.chars().take(limit).collect())
}

/// How long a title may be.
pub const TITLE_CHARS: usize = 200;
