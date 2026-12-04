//! A Claude Code session as a person reads it: the prompts, the replies, the tool calls with
//! their results.
//!
//! Claude Code writes a session to `~/.claude/projects/<dir>/<session>.jsonl`, one JSON record a
//! line, and a subagent's to `<session>/subagents/agent-<id>.jsonl`. This reads those lines; it
//! touches no file and no Box. The caller hands it the bytes, from an archive or a running Box.

use serde::Serialize;
use serde_json::Value;

/// A tool's input is shown by the first of these fields it has, else as JSON.
const TOOL_SUMMARY: [&str; 7] = [
    "command",
    "file_path",
    "pattern",
    "url",
    "query",
    "description",
    "prompt",
];
/// How much of a tool's result and input a page shows. The rest is in the archive.
const RESULT_CHARS: usize = 4000;
const INPUT_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Prompt,
    Reply,
    Thinking,
    Tool,
    Result,
    PullRequest,
    Title,
    Cost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub kind: EntryKind,
    pub at: String,
    pub text: String,
    /// A tool call's tool.
    pub name: String,
    /// What pairs a tool call with its result.
    pub r#ref: String,
    pub error: bool,
}

/// A transcript file: its path under `~/.claude/projects`, and the session it is a subagent of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    pub path: String,
    pub id: String,
    pub bytes: u64,
    /// Seconds since the epoch.
    pub modified: u64,
    pub parent: Option<String>,
}

impl Session {
    /// A transcript at `path` under `~/.claude/projects`, or `None` for any other file.
    pub fn at(path: &str, bytes: u64, modified: u64) -> Option<Self> {
        let id = path.rsplit('/').next()?.strip_suffix(".jsonl")?;
        if id.is_empty() {
            return None;
        }
        let parts: Vec<&str> = path.split('/').collect();
        let parent =
            (parts.len() >= 4 && parts[parts.len() - 2] == "subagents").then(|| parts[parts.len() - 3].to_owned());

        Some(Self {
            path: path.to_owned(),
            id: id.to_owned(),
            bytes,
            modified,
            parent,
        })
    }
}

/// The sessions newest first, each followed by its subagents. The flag marks a subagent. A
/// subagent whose session is not there stands on its own.
pub fn tree(mut sessions: Vec<Session>) -> Vec<(Session, bool)> {
    sessions.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.path.cmp(&b.path)));
    let top: Vec<&str> = sessions
        .iter()
        .filter(|session| session.parent.is_none())
        .map(|session| session.id.as_str())
        .collect();

    let mut ordered = Vec::new();
    for session in &sessions {
        match &session.parent {
            Some(parent) if top.contains(&parent.as_str()) => continue,
            Some(_) => ordered.push((session.clone(), true)),
            None => {
                ordered.push((session.clone(), false));
                ordered.extend(
                    sessions
                        .iter()
                        .filter(|sub| sub.parent.as_deref() == Some(session.id.as_str()))
                        .map(|sub| (sub.clone(), true)),
                );
            }
        }
    }

    ordered
}

/// What the whole lines of `chunk` show. A chunk read from the middle of a file starts inside a
/// line, which is no whole record and shows nothing.
pub fn read(chunk: &[u8]) -> Vec<Entry> {
    String::from_utf8_lossy(chunk).lines().flat_map(entries).collect()
}

/// What one record of a transcript shows. Records that only steer Claude Code show nothing.
pub fn entries(line: &str) -> Vec<Entry> {
    let Ok(Value::Object(record)) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or_default().to_owned();
    let at = text(record.get("timestamp"));
    let entry = |kind, text: String| Entry {
        kind,
        at: at.clone(),
        text,
        name: String::new(),
        r#ref: String::new(),
        error: false,
    };

    match record.get("type").and_then(Value::as_str) {
        Some("custom-title") => return vec![entry(EntryKind::Title, text(record.get("customTitle")))],
        Some("pr-link") => return vec![entry(EntryKind::PullRequest, text(record.get("prUrl")))],
        Some("cost-state") => {
            let lines = format!(
                "+{} -{} lines",
                record.get("totalLinesAdded").and_then(Value::as_i64).unwrap_or(0),
                record.get("totalLinesRemoved").and_then(Value::as_i64).unwrap_or(0)
            );
            let shown = match record.get("totalCostUSD").and_then(Value::as_f64) {
                Some(cost) => format!("${cost:.2}, {lines}"),
                None => lines,
            };
            return vec![entry(EntryKind::Cost, shown)];
        }
        Some("user" | "assistant") => {}
        _ => return Vec::new(),
    }
    if record.get("isMeta").and_then(Value::as_bool) == Some(true) {
        return Vec::new();
    }
    let said = if record.get("type").and_then(Value::as_str) == Some("user") {
        EntryKind::Prompt
    } else {
        EntryKind::Reply
    };

    let content = record.get("message").and_then(|message| message.get("content"));
    if let Some(Value::String(content)) = content {
        return if content.trim().is_empty() {
            Vec::new()
        } else {
            vec![entry(said, content.clone())]
        };
    }
    let Some(Value::Array(blocks)) = content else {
        return Vec::new();
    };

    let mut found = Vec::new();
    for block in blocks {
        let field = |name: &str| block.get(name).and_then(Value::as_str).unwrap_or_default();
        match field("type") {
            "text" if !field("text").trim().is_empty() => found.push(entry(said, field("text").to_owned())),
            "thinking" if !field("thinking").trim().is_empty() => {
                found.push(entry(EntryKind::Thinking, field("thinking").to_owned()));
            }
            "tool_use" => found.push(Entry {
                name: field("name").to_owned(),
                r#ref: field("id").to_owned(),
                ..entry(EntryKind::Tool, clip(&summary(block.get("input")), INPUT_CHARS))
            }),
            "tool_result" => found.push(Entry {
                r#ref: field("tool_use_id").to_owned(),
                error: block.get("is_error").and_then(Value::as_bool) == Some(true),
                ..entry(EntryKind::Result, clip(&text_of(block.get("content")), RESULT_CHARS))
            }),
            _ => {}
        }
    }

    found
}

fn summary(input: Option<&Value>) -> String {
    let Some(Value::Object(fields)) = input else {
        return input.map(Value::to_string).unwrap_or_default();
    };
    TOOL_SUMMARY
        .iter()
        .find_map(|name| {
            fields
                .get(*name)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
        })
        .map_or_else(|| Value::Object(fields.clone()).to_string(), str::to_owned)
}

fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn clip(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_owned();
    }
    let kept: String = text.chars().take(limit).collect();

    format!("{kept}\n... {} more characters", count - limit)
}
