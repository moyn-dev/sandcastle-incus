//! Claude Code's sessions: `~/.claude/projects/<dir>/<session>.jsonl`, one JSON record a line,
//! and a subagent's at `<session>/subagents/agent-<id>.jsonl`. A page shows them with
//! `actions::transcript`, unchanged; this reads what the index keeps.

use std::collections::HashMap;

use laravel::time::Timestamp;
use serde_json::Value;

use super::tools::{Output, chars, json_text};
use super::{Event, Parsed, Signals, Turn, What, changed, first_line, time, tool_input};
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
    /// Each model call once, in the order first seen, with the time it was first seen and the
    /// largest of each count its records carry.
    turns: Vec<(Option<Timestamp>, Turn)>,
    turn_of: HashMap<String, usize>,
    custom_title: Option<String>,
    summary: Option<String>,
    effort: Option<String>,
    permission: Option<String>,
    version: Option<String>,
    /// The message that ended the agent's turn and where its `TurnEnd` is: a message is one record
    /// per block, each with the stop reason, and the turn ends with the last of them.
    ended_by: Option<(String, usize)>,
    /// It is a fork: it starts with a copy of another session's records.
    forked: bool,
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
                native_key: None,
                ran_on: Vec::new(),
                directory: None,
                signals: Signals {
                    spans: true,
                    turn_ends: false,
                    interruptions: true,
                },
            },
            usage: HashMap::new(),
            turns: Vec::new(),
            turn_of: HashMap::new(),
            custom_title: None,
            summary: None,
            effort: None,
            permission: None,
            version: None,
            ended_by: None,
            forked: false,
        })
    }

    pub fn line(&mut self, line: &str) {
        let Ok(Value::Object(record)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        // What a fork copied happened in the session it is a fork of, and is counted there.
        if record.get("forkedFrom").is_some_and(|from| !from.is_null()) {
            self.forked = true;
            return;
        }
        let text = |name: &str| record.get(name).and_then(Value::as_str);
        let at = time(text("timestamp"));
        let mut found = Vec::new();
        if self.parsed.directory.is_none() {
            self.parsed.directory = text("cwd").map(str::to_owned);
        }
        if changed(&mut self.version, text("version").unwrap_or_default()) {
            found.extend(self.version.clone().map(What::Version));
        }
        if changed(&mut self.effort, text("effort").unwrap_or_default()) {
            found.extend(self.effort.clone().map(What::Effort));
        }
        if changed(&mut self.permission, text("permissionMode").unwrap_or_default())
            && let Some(mode) = &self.permission
        {
            found.push(What::Plan(mode == "plan"));
            found.push(What::Permission(mode.clone()));
        }

        match text("type") {
            Some("custom-title") => self.custom_title = text("customTitle").map(str::to_owned),
            Some("summary") => self.summary = text("summary").map(str::to_owned),
            Some("pr-link") => found.push(What::PullRequest),
            Some("cost-state") => found.extend(record.get("totalCostUSD").and_then(Value::as_f64).map(What::Cost)),
            Some("user" | "assistant") => {
                self.message(&record, at, &mut found);
                // What Claude Code knows of the call beside the text it gave the model.
                let told = record.get("toolUseResult");
                let told = |name: &str| told.and_then(|told| told.get(name));
                for what in &mut found {
                    if let What::Result { output, .. } = what {
                        output.stopped |= told("interrupted").and_then(Value::as_bool) == Some(true);
                        output.began |= output.stopped && told("stdout").is_some();
                        output.running |= told("backgroundTaskId").is_some_and(Value::is_string);
                        output.exit = output.exit.filter(|_| !output.running);
                    }
                }
            }
            Some("system") if text("subtype") == Some("compact_boundary") => found.push(What::Compaction),
            Some("attachment") => found.extend(
                record
                    .get("attachment")
                    .and_then(|attachment| attachment.get("prompt"))
                    .and_then(Value::as_str)
                    .and_then(finished),
            ),
            _ => {}
        }

        self.parsed
            .events
            .extend(found.into_iter().map(|what| Event::new(at, what)));
    }

    fn message(&mut self, record: &serde_json::Map<String, Value>, at: Option<Timestamp>, found: &mut Vec<What>) {
        let flag = |name: &str| record.get(name).and_then(Value::as_bool) == Some(true);
        if flag("isApiErrorMessage") {
            found.push(What::Error);
            found.push(What::TurnEnd);
            return;
        }
        if flag("isCompactSummary") {
            found.push(What::Compaction);
            return;
        }
        if flag("isMeta") {
            return;
        }
        let user = record.get("type").and_then(Value::as_str) == Some("user");
        let message = record.get("message");
        if !user && let Some(message) = message {
            let model = message
                .get("model")
                .and_then(Value::as_str)
                .filter(|model| !model.starts_with('<'));
            if let Some(model) = model {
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
                self.turn(id, at, model, usage);
            }
        }

        match message.and_then(|message| message.get("content")) {
            Some(Value::String(said)) if user => {
                found.extend(user_text(said));
            }
            Some(Value::String(said)) => found.push(What::Said { chars: chars(said) }),
            Some(Value::Array(blocks)) => {
                for block in blocks {
                    let field = |name: &str| block.get(name).and_then(Value::as_str).unwrap_or_default();
                    match field("type") {
                        "text" if user => found.extend(user_text(field("text"))),
                        "text" => found.push(What::Said {
                            chars: chars(field("text")),
                        }),
                        "thinking" => found.push(What::Said { chars: 0 }),
                        "tool_use" => found.push(
                            What::tool(
                                field("id"),
                                field("name"),
                                tool_input(block.get("input")),
                                block.get("input").unwrap_or(&Value::Null),
                            )
                            .made_in(record.get("cwd").and_then(Value::as_str)),
                        ),
                        "tool_result" => {
                            let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
                            found.push(What::result(
                                field("tool_use_id"),
                                failed,
                                // Claude Code marks every other exit code as an error.
                                (!failed).then_some(0),
                                &block.get("content").map(json_text).unwrap_or_default(),
                            ));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if !user {
            self.turn_end(message, found);
        }
    }

    /// Notes the end of the agent's turn, at the last record of the message that ends it.
    fn turn_end(&mut self, message: Option<&Value>, found: &mut Vec<What>) {
        let field = |name: &str| message.and_then(|message| message.get(name)).and_then(Value::as_str);
        let Some(reason) = field("stop_reason") else {
            return;
        };
        self.parsed.signals.turn_ends = true;
        if !matches!(reason, "end_turn" | "stop_sequence" | "refusal" | "max_tokens") {
            return;
        }
        let id = field("id").unwrap_or_default();
        if let Some((_, index)) = self.ended_by.take_if(|(ended_by, _)| ended_by == id) {
            self.parsed.events.remove(index);
        }
        self.ended_by = Some((id.to_owned(), self.parsed.events.len() + found.len()));
        found.push(What::TurnEnd);
    }

    /// Notes a record of the model call `id`: every record of a call carries its usage.
    fn turn(&mut self, id: &str, at: Option<Timestamp>, model: Option<&str>, usage: &Value) {
        let count = |path: &str| usage.pointer(path).and_then(Value::as_i64);
        let written = count("/cache_creation_input_tokens").unwrap_or(0);
        let written_1h = count("/cache_creation/ephemeral_1h_input_tokens");
        let written_5m = count("/cache_creation/ephemeral_5m_input_tokens");
        let seen = Turn {
            model: model.map(str::to_owned),
            input: count("/input_tokens").unwrap_or(0),
            cache_read: count("/cache_read_input_tokens").unwrap_or(0),
            cache_write_5m: written_5m.unwrap_or(if written_1h.is_none() { written } else { 0 }),
            cache_write_1h: written_1h.unwrap_or(0),
            output: count("/output_tokens").unwrap_or(0),
        };
        let index = *self.turn_of.entry(id.to_owned()).or_insert_with(|| {
            self.turns.push((at, Turn::default()));
            self.turns.len() - 1
        });
        let (first_at, turn) = &mut self.turns[index];
        *first_at = first_at.or(at);
        turn.model = turn.model.take().or(seen.model);
        turn.input = turn.input.max(seen.input);
        turn.cache_read = turn.cache_read.max(seen.cache_read);
        turn.cache_write_5m = turn.cache_write_5m.max(seen.cache_write_5m);
        turn.cache_write_1h = turn.cache_write_1h.max(seen.cache_write_1h);
        turn.output = turn.output.max(seen.output);
    }

    /// Whether the file is a fork nobody used: it has the original's records, and of its own only the
    /// modes it started with.
    pub fn is_untouched_fork(&self) -> bool {
        let used = |event: &Event| {
            matches!(
                event.what,
                What::Prompt(_) | What::Said { .. } | What::Tool { .. } | What::Turn(_)
            )
        };

        self.forked
            && !self.parsed.events.iter().any(used)
            && !self.turns.iter().any(|(_, turn)| turn.context() > 0 || turn.output > 0)
    }

    pub fn finish(mut self) -> Option<Parsed> {
        self.parsed.events.extend(
            self.turns
                .drain(..)
                // Claude Code's own `<synthetic>` records, such as an API error, carry a usage of
                // nothing: no model call sent them.
                .filter(|(_, turn)| turn.context() > 0 || turn.output > 0)
                .map(|(at, turn)| Event::new(at, What::Turn(turn))),
        );
        if self.parsed.events.is_empty() || self.is_untouched_fork() {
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
            .and_then(first_line);

        Some(self.parsed)
    }
}

/// What a user record's text is: a person's prompt unless Claude Code wrote it, which it does for
/// an interrupt, what a local command printed, and a background task that ended.
fn user_text(text: &str) -> Option<What> {
    let start = text.trim_start();
    if start.starts_with("[Request interrupted") {
        return Some(What::Interrupted);
    }
    if start.starts_with("<task-notification>") {
        return finished(start);
    }
    (!start.is_empty() && !start.starts_with("<local-command-stdout>") && !start.starts_with("<local-command-stderr>"))
        .then(|| What::Prompt(text.to_owned()))
}

/// The background command a `<task-notification>` says ended, when it says how.
fn finished(text: &str) -> Option<What> {
    if !text.trim_start().starts_with("<task-notification>") {
        return None;
    }
    let tag = |name: &str| {
        let (_, rest) = text.split_once(&format!("<{name}>"))?;
        Some(rest.split_once(&format!("</{name}>"))?.0.trim())
    };
    let failed = match tag("status")? {
        "completed" => false,
        "failed" => true,
        _ => return None,
    };
    let exit = tag("summary")
        .and_then(|summary| summary.rsplit_once("exit code "))
        .and_then(|(_, code)| code.trim_end_matches(')').parse().ok());

    let mut output = Output::of(failed, exit, "");
    output.stopped |= failed && exit.is_none();

    Some(What::Finished {
        id: tag("tool-use-id")?.to_owned(),
        output,
    })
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
    const TURNS: &str = include_str!("../../../tests/fixtures/sessions/claude-turns.jsonl");

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    fn assistant(id: &str, second: u32, cache_read: i64) -> String {
        format!(
            r#"{{"parentUuid":null,"isSidechain":false,"message":{{"model":"claude-opus-5-5","id":"{id}","type":"message","role":"assistant","content":[{{"type":"text","text":"ok"}}],"stop_reason":"end_turn","usage":{{"input_tokens":5,"cache_creation_input_tokens":100,"cache_read_input_tokens":{cache_read},"output_tokens":50,"service_tier":"standard"}}}},"type":"assistant","uuid":"u-{id}","timestamp":"2026-12-20T10:00:{second:02}.000Z","sessionId":"s-large"}}"#
        )
    }

    /// Claude Code writes a compaction twice: a `compact_boundary` record and the summary it
    /// starts the next context with. Either ends a large context's run (#551).
    #[test]
    fn a_compaction_record_makes_the_next_large_context_another_occurrence() {
        let prompt = r#"{"type":"user","timestamp":"2026-12-20T10:00:00.000Z","sessionId":"s-large","message":{"role":"user","content":"Go on"}}"#;
        let boundary = r#"{"type":"system","subtype":"compact_boundary","timestamp":"2026-12-20T10:00:20.000Z","sessionId":"s-large"}"#;
        let summary = r#"{"type":"user","isCompactSummary":true,"timestamp":"2026-12-20T10:00:21.000Z","sessionId":"s-large","message":{"role":"user","content":"This session is being continued."}}"#;
        let large_since = |compaction: &[&str]| {
            let mut lines = vec![prompt.to_owned(), assistant("msg_1", 10, 250_000)];
            lines.extend(compaction.iter().map(|line| (*line).to_owned()));
            lines.push(assistant("msg_2", 30, 240_000));
            let parsed = parse(".claude/projects/-work/s-large.jsonl", lines).expect("a session");
            metrics::of(&parsed.events).large_since_turn
        };

        assert_eq!(large_since(&[]), Some(1), "one run of large turns");
        assert_eq!(large_since(&[boundary]), Some(2));
        assert_eq!(large_since(&[summary]), Some(2));
        assert_eq!(large_since(&[boundary, summary]), Some(2));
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

    fn close(actual: Option<f64>, expected: f64) -> bool {
        actual.is_some_and(|actual| (actual - expected).abs() < 1e-9)
    }

    #[test]
    fn each_model_call_is_one_turn_with_its_context_cache_and_cost() {
        let parsed = parse(".claude/projects/-work/s-turns.jsonl", lines(TURNS)).expect("a session");

        let turns: Vec<(i64, i64, i64, i64, i64)> = parsed
            .events
            .iter()
            .filter_map(|event| match &event.what {
                What::Turn(turn) => Some((
                    turn.input,
                    turn.cache_read,
                    turn.cache_write_5m,
                    turn.cache_write_1h,
                    turn.output,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            turns,
            [
                (10, 0, 0, 20_000, 150),
                (5, 20_000, 1_000, 0, 200),
                (5, 0, 0, 22_000, 300),
                (5, 200_000, 10_000, 0, 400),
                (5, 0, 0, 30_000, 50),
            ],
            "two records of one call are one turn, and a write without its split is a 5-minute one"
        );

        let metrics = metrics::of(&parsed.events);
        assert_eq!(metrics.input_tokens, 20_010 + 21_005 + 22_005 + 210_005 + 30_005);
        assert_eq!(metrics.output_tokens, 1_100);
        assert_eq!(metrics.turns, 5);
        assert_eq!(metrics.context_tokens, 30_005, "the context after the compaction");
        assert_eq!(metrics.peak_context_tokens, 210_005);
        assert_eq!(metrics.cache_read_tokens, 220_000);
        assert_eq!(metrics.cache_write_tokens, 83_000);
        assert_eq!(
            metrics.rebuilds,
            [metrics::Rebuild {
                at: time(Some("2026-12-20T10:10:01.000Z")),
                context_tokens: 22_005,
                cache_write_tokens: 22_000,
                seconds_since_previous: Some(540),
            }],
            "the first turn and the turn after the compaction are no rebuilds"
        );
        // claude-opus-5-5 per million: input 4, cache read 0.20, 5-minute write 5, 1-hour write 8,
        // output 20. In millionths of a dollar the turns cost 163,040, 13,020, 182,020, 98,020
        // and 241,020: 697,120 in all.
        assert!(close(metrics.last_turn_cost_usd, 0.241_02));
        assert!(close(metrics.turn_cost_usd, 0.697_12 / 5.0));
        assert!(close(metrics.over_200k_share, 98_020.0 / 697_120.0));
    }
}
