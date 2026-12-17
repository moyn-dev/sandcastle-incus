//! Claude Code's sessions: `~/.claude/projects/<dir>/<session>.jsonl`, one JSON record a line,
//! and a subagent's at `<session>/subagents/agent-<id>.jsonl`. A page shows them with
//! `actions::transcript`, unchanged; this reads what the index keeps.

use std::collections::HashMap;

use serde_json::Value;

use super::{Event, Parsed, TITLE_CHARS, What, first_line, time, tool_input};
use crate::actions::transcript::Session;
use crate::models::Agent;

/// Where Claude Code's sessions are in an archive.
pub const PROJECTS: &str = ".claude/projects/";

/// Reads what is kept for the index of one session file. `path` is its path in the archive.
/// `None` for a file that is no session.
pub struct Reader {
    parsed: Parsed,
    /// Each model call's tokens so far: Claude Code writes one record per content block, each with
    /// the call's usage, so a call is counted once, by what grew.
    usage: HashMap<String, (i64, i64)>,
    custom_title: Option<String>,
    summary: Option<String>,
}

impl Reader {
    pub fn at(path: &str) -> Option<Self> {
        let under = path.strip_prefix(PROJECTS)?;
        let session = Session::at(under, 0, 0)?;

        Some(Self {
            parsed: Parsed {
                agent: Agent::Claude,
                key: session.id,
                parent_key: session.parent,
                member: path.to_owned(),
                title: None,
                events: Vec::new(),
            },
            usage: HashMap::new(),
            custom_title: None,
            summary: None,
        })
    }

    pub fn line(&mut self, line: &str) {
        let Ok(Value::Object(record)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let text = |name: &str| record.get(name).and_then(Value::as_str);
        let at = time(text("timestamp"));
        let mut found = Vec::new();

        match text("type") {
            Some("custom-title") => self.custom_title = text("customTitle").map(str::to_owned),
            Some("summary") => self.summary = text("summary").map(str::to_owned),
            Some("pr-link") => found.push(What::PullRequest),
            Some("cost-state") => found.extend(record.get("totalCostUSD").and_then(Value::as_f64).map(What::Cost)),
            Some("user" | "assistant") => self.message(&record, &mut found),
            _ => {}
        }

        self.parsed
            .events
            .extend(found.into_iter().map(|what| Event::new(at, what)));
    }

    fn message(&mut self, record: &serde_json::Map<String, Value>, found: &mut Vec<What>) {
        let flag = |name: &str| record.get(name).and_then(Value::as_bool) == Some(true);
        if flag("isApiErrorMessage") {
            found.push(What::Error);
            return;
        }
        if flag("isMeta") || flag("isCompactSummary") {
            return;
        }
        let user = record.get("type").and_then(Value::as_str) == Some("user");
        let message = record.get("message");
        if !user && let Some(message) = message {
            if let Some(model) = message.get("model").and_then(Value::as_str)
                && !model.starts_with('<')
            {
                found.push(What::Model(model.to_owned()));
            }
            if let (Some(id), Some(usage)) = (message.get("id").and_then(Value::as_str), message.get("usage")) {
                let count = |name: &str| usage.get(name).and_then(Value::as_i64).unwrap_or(0);
                let input =
                    count("input_tokens") + count("cache_creation_input_tokens") + count("cache_read_input_tokens");
                let output = count("output_tokens");
                let seen = self.usage.entry(id.to_owned()).or_insert((0, 0));
                let grown = ((input - seen.0).max(0), (output - seen.1).max(0));
                *seen = (seen.0.max(input), seen.1.max(output));
                if grown != (0, 0) {
                    found.push(What::Usage {
                        input: grown.0,
                        output: grown.1,
                    });
                }
            }
        }

        match message.and_then(|message| message.get("content")) {
            Some(Value::String(said)) if user => {
                if is_prompt(said) {
                    found.push(What::Prompt(said.clone()));
                }
            }
            Some(Value::String(_)) => found.push(What::Said),
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    let field = |name: &str| block.get(name).and_then(Value::as_str).unwrap_or_default();
                    match field("type") {
                        "text" if user && is_prompt(field("text")) => {
                            found.push(What::Prompt(field("text").to_owned()))
                        }
                        "text" | "thinking" => found.push(What::Said),
                        "tool_use" => found.push(What::Tool {
                            id: field("id").to_owned(),
                            name: field("name").to_owned(),
                            input: tool_input(block.get("input")),
                        }),
                        "tool_result" => found.push(What::Result {
                            id: field("tool_use_id").to_owned(),
                            error: block.get("is_error").and_then(Value::as_bool) == Some(true),
                        }),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    pub fn finish(mut self) -> Option<Parsed> {
        if self.parsed.events.is_empty() {
            return None;
        }
        let first_prompt = self.parsed.events.iter().find_map(|event| match &event.what {
            What::Prompt(text) => Some(text.as_str()),
            _ => None,
        });
        self.parsed.title = self
            .custom_title
            .as_deref()
            .or(self.summary.as_deref())
            .or(first_prompt)
            .and_then(|title| first_line(title, TITLE_CHARS));

        Some(self.parsed)
    }
}

/// A user record's text is a person's prompt unless Claude Code wrote it: an interrupt notice or
/// what a local command printed.
fn is_prompt(text: &str) -> bool {
    let text = text.trim_start();
    !text.is_empty()
        && !text.starts_with("[Request interrupted")
        && !text.starts_with("<local-command-stdout>")
        && !text.starts_with("<local-command-stderr>")
}

/// One file's lines, read for the index.
pub fn parse(path: &str, lines: impl IntoIterator<Item = String>) -> Option<Parsed> {
    let mut reader = Reader::at(path)?;
    for line in lines {
        reader.line(&line);
    }

    reader.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::agent_sessions::metrics;

    const SESSION: &str = include_str!("../../../tests/fixtures/sessions/claude.jsonl");

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_claude_session_gives_its_prompts_tools_tokens_and_outcome() {
        let parsed = parse(".claude/projects/-home-lena-kitchen/s-1.jsonl", lines(SESSION)).expect("a session");

        assert_eq!(parsed.key, "s-1");
        assert_eq!(parsed.parent_key, None);
        assert_eq!(parsed.title.as_deref(), Some("Fix the archive page"));
        let prompts: Vec<&str> = parsed
            .events
            .iter()
            .filter_map(|event| match &event.what {
                What::Prompt(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            prompts,
            ["Fix the failing test\nand open a pull request", "Thanks, now merge it."]
        );

        let metrics = metrics::of(&parsed.events);
        assert_eq!(metrics.tool_calls, 4);
        assert_eq!(metrics.tool_errors, 1);
        assert_eq!(metrics.retries, 1);
        assert_eq!(metrics.input_tokens, 1110 + 1112);
        assert_eq!(metrics.output_tokens, 5 + 7);
        assert_eq!(metrics.commits, 1);
        assert!(metrics.pull_opened);
        assert_eq!(metrics.cost_usd, Some(0.42));
        assert_eq!(metrics.errors, 1);
        assert_eq!(metrics.models, ["claude-opus-5-5"]);
        assert_eq!(metrics.duration_seconds, 120);
    }

    #[test]
    fn a_subagent_names_its_session_and_a_file_elsewhere_is_none() {
        let line = r#"{"type":"user","timestamp":"2026-12-16T10:00:00Z","message":{"content":"Look around"}}"#;
        let parsed = parse(
            ".claude/projects/-home-lena-kitchen/s-1/subagents/agent-a1.jsonl",
            [line.to_owned()],
        )
        .expect("a subagent");

        assert_eq!(parsed.key, "agent-a1");
        assert_eq!(parsed.parent_key.as_deref(), Some("s-1"));
        assert!(parse(".codex/sessions/x.jsonl", [line.to_owned()]).is_none());
        assert!(
            parse(
                ".claude/projects/-home-lena-kitchen/empty.jsonl",
                ["not json".to_owned()]
            )
            .is_none()
        );
    }
}
