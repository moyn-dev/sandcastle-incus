//! Codex's sessions: `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`, one JSON record a line.
//! `session_meta` names the session, `turn_context` the model, `event_msg` the person's prompts,
//! the token counts and errors, and `response_item` the replies, the reasoning and the tool calls
//! with their outputs. `src/actions/activity.py` reads the same records on a Box.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::tools::{Output, chars, failure, json_text};
use super::{Event, Parsed, Signals, Turn, What, changed, edits, first_line, time, tool_input};
use crate::actions::transcript::{Entry, EntryKind};
use crate::models::Agent;

/// Where Codex's sessions are in an archive.
pub const SESSIONS: &str = ".codex/sessions/";

/// How a tool's output says its command failed, when the output is text.
static EXIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^(?:Exit code:|Process exited with code)\s*(-?\d+)").unwrap());

/// How much of a tool's result and input a page shows, as for Claude Code.
const RESULT_CHARS: usize = 4000;
const INPUT_CHARS: usize = 400;

pub fn is_session(path: &str) -> bool {
    path.strip_prefix(SESSIONS).is_some_and(|under| {
        under
            .rsplit('/')
            .next()
            .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl"))
    })
}

pub struct Reader {
    parsed: Parsed,
    /// The session's running token total, whose growth is what each count adds.
    total: (i64, i64),
    /// The model of the latest `turn_context`, for the turns after it.
    model: Option<String>,
    /// A rollout repeats a prompt as a `response_item`; it counts once, from its `event_msg`,
    /// unless the file has none.
    replayed_prompts: Vec<Event>,
    told_prompt: bool,
    effort: Option<String>,
    permission: Option<String>,
    /// The calls whose item says they failed, with the error in it: the output of an MCP call does
    /// not say that it is one.
    failed: HashMap<String, String>,
    /// Where the turn works, when it says so.
    turn_directory: Option<String>,
}

impl Reader {
    pub fn at(path: &str) -> Option<Self> {
        if !is_session(path) {
            return None;
        }
        let stem = path.rsplit('/').next()?.strip_suffix(".jsonl")?;

        Some(Self {
            parsed: Parsed {
                agent: Agent::Codex,
                key: stem.to_owned(),
                parent_key: None,
                member: path.to_owned(),
                title: None,
                events: Vec::new(),
                native_key: None,
                ran_on: Vec::new(),
                directory: None,
                signals: Signals {
                    spans: true,
                    ..Signals::default()
                },
            },
            total: (0, 0),
            model: None,
            replayed_prompts: Vec::new(),
            told_prompt: false,
            effort: None,
            permission: None,
            failed: HashMap::new(),
            turn_directory: None,
        })
    }

    pub fn line(&mut self, line: &str) {
        let Ok(Value::Object(record)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let at = time(record.get("timestamp").and_then(Value::as_str));
        let payload = record.get("payload").cloned().unwrap_or(Value::Null);
        let field = |name: &str| payload.get(name).and_then(Value::as_str).unwrap_or_default();
        let model = &mut self.model;
        let signals = &mut self.parsed.signals;
        let directory = &mut self.parsed.directory;
        let events = &mut self.parsed.events;
        let mut push = |what| events.push(Event::new(at, what));

        match record.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                if let Some(id) = payload.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                    self.parsed.key = id.to_owned();
                }
                if !field("cwd").is_empty() {
                    *directory = Some(field("cwd").to_owned());
                }
                if !field("cli_version").is_empty() {
                    push(What::Version(field("cli_version").to_owned()));
                }
            }
            Some("turn_context") => {
                if !field("cwd").is_empty() {
                    self.turn_directory = Some(field("cwd").to_owned());
                }
                if !field("model").is_empty() {
                    *model = Some(field("model").to_owned());
                    push(What::Model(field("model").to_owned()));
                }
                if changed(&mut self.effort, field("effort")) {
                    push(What::Effort(field("effort").to_owned()));
                }
                let word = |path: &str| payload.pointer(path).and_then(Value::as_str);
                if let Some(sandbox) = word("/sandbox_policy/type")
                    && changed(&mut self.permission, sandbox)
                {
                    push(What::Permission(sandbox.to_owned()));
                }
                if let Some(mode) = word("/collaboration_mode/mode") {
                    push(What::Plan(mode == "plan"));
                }
            }
            Some("compacted") => push(What::Compaction),
            Some("event_msg") => match field("type") {
                "user_message" => {
                    if !field("message").trim().is_empty() {
                        push(What::Prompt(field("message").to_owned()));
                        self.told_prompt = true;
                    }
                }
                "agent_message" | "agent_reasoning" => push(What::Said { chars: 0 }),
                "task_started" | "turn_started" => {
                    (signals.turn_ends, signals.interruptions) = (true, true);
                    if let Some(mode) = payload.get("collaboration_mode_kind").and_then(Value::as_str) {
                        push(What::Plan(mode == "plan"));
                    }
                }
                "task_complete" | "turn_complete" => {
                    (signals.turn_ends, signals.interruptions) = (true, true);
                    push(What::TurnEnd);
                }
                "turn_aborted" => {
                    (signals.turn_ends, signals.interruptions) = (true, true);
                    push(match field("reason") {
                        "interrupted" => What::Interrupted,
                        _ => What::TurnEnd,
                    });
                }
                "context_compacted" => push(What::Compaction),
                "item_completed" => {
                    let item = |name: &str| payload.pointer(&format!("/item/{name}"));
                    let text = |name: &str| item(name).and_then(Value::as_str).unwrap_or_default();
                    if matches!(text("status"), "failed" | "declined") {
                        let error = ["error", "result"].iter().find_map(|name| item(name));
                        self.failed
                            .insert(text("id").to_owned(), error.map(json_text).unwrap_or_default());
                    }
                    // A command that outlives its call ends here; the call's own output only says
                    // that it still runs. A negative code is a command Codex stopped.
                    if text("type") == "CommandExecution"
                        && let Some(code) = item("exit_code").and_then(Value::as_i64).filter(|code| *code >= 0)
                    {
                        push(What::Finished {
                            id: text("id").to_owned(),
                            output: Output::of(code != 0, Some(code), text("aggregated_output")),
                        });
                    }
                }
                "error" | "stream_error" => push(What::Error),
                "token_count" => {
                    let total = payload.pointer("/info/total_token_usage");
                    if let Some(total) = total {
                        let count = |name: &str| total.get(name).and_then(Value::as_i64).unwrap_or(0);
                        let now = (count("input_tokens"), count("output_tokens"));
                        let grown = ((now.0 - self.total.0).max(0), (now.1 - self.total.1).max(0));
                        self.total = (self.total.0.max(now.0), self.total.1.max(now.1));
                        if grown != (0, 0) {
                            push(What::Usage {
                                input: grown.0,
                                output: grown.1,
                            });
                            // A count that did not grow repeats the turn before.
                            if let Some(last) = payload.pointer("/info/last_token_usage") {
                                let count = |name: &str| last.get(name).and_then(Value::as_i64).unwrap_or(0);
                                let cached = count("cached_input_tokens");
                                push(What::Turn(Turn {
                                    model: model.clone(),
                                    input: (count("input_tokens") - cached).max(0),
                                    cache_read: cached,
                                    cache_write_5m: 0,
                                    cache_write_1h: 0,
                                    output: count("output_tokens"),
                                }));
                            }
                        }
                    }
                }
                _ => {}
            },
            Some("response_item") => match field("type") {
                "message" if field("role") == "user" => {
                    let said = said_text(&payload);
                    if !said.trim().is_empty() && !said.trim_start().starts_with('<') {
                        self.replayed_prompts.push(Event::new(at, What::Prompt(said)));
                    }
                }
                "message" if field("role") == "assistant" => push(What::Said {
                    chars: chars(&said_text(&payload)),
                }),
                "reasoning" => push(What::Said { chars: 0 }),
                // What Codex tells the model, as a developer, is nobody's work.
                "message" => {}
                "function_call" | "custom_tool_call" | "local_shell_call" => {
                    let (name, input) = call(&payload);
                    // An MCP tool's server is beside its name.
                    let name = match field("namespace").trim_end_matches('_') {
                        "" => name,
                        namespace => format!("{namespace}__{name}"),
                    };
                    let whole = whole(&payload);
                    let named = ["workdir", "working_directory", "cwd"]
                        .iter()
                        .find_map(|name| whole.get(*name)?.as_str());
                    let from = self.turn_directory.as_deref().or(directory.as_deref());
                    let made_in = named.map(|named| edits::resolved(named, from));
                    push(What::tool(field("call_id"), &name, input, &whole).made_in(made_in.as_deref().or(from)));
                    if field("type") == "local_shell_call" && !field("status").is_empty() {
                        push(match field("status") {
                            "incomplete" => What::stopped(field("call_id"), ""),
                            status => What::result(field("call_id"), status == "failed", None, ""),
                        });
                    }
                }
                "function_call_output" | "custom_tool_call_output" => push(What::result(
                    field("call_id"),
                    failed(payload.get("output")) || self.failed.contains_key(field("call_id")),
                    exit_code(payload.get("output")),
                    &match payload.get("output") {
                        Some(parts @ Value::Array(_)) => json_text(parts),
                        output => output_text(output),
                    },
                )),
                _ => {}
            },
            _ => {}
        }
    }

    pub fn finish(mut self) -> Option<Parsed> {
        if !self.told_prompt {
            self.parsed.events.append(&mut self.replayed_prompts);
            self.parsed.events.sort_by_key(|event| event.at);
        }
        if self.parsed.events.is_empty() {
            return None;
        }
        for event in &mut self.parsed.events {
            if let What::Result { id, error, output } = &mut event.what
                && !output.running
                && let Some(told) = self.failed.get(id)
            {
                error.get_or_insert_with(|| failure(told));
            }
        }
        self.parsed.title = self.parsed.events.iter().find_map(|event| match &event.what {
            What::Prompt(text) => first_line(text),
            _ => None,
        });

        Some(self.parsed)
    }
}

pub fn parse(path: &str, lines: impl IntoIterator<Item = String>) -> Option<Parsed> {
    let mut reader = Reader::at(path)?;
    for line in lines {
        reader.line(&line);
    }

    reader.finish()
}

/// What one record of a rollout shows on a page, unredacted: the person's prompts, the replies,
/// the reasoning, the tool calls and their outputs.
pub fn entries(line: &str) -> Vec<Entry> {
    let Ok(Value::Object(record)) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let at = record
        .get("timestamp")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let payload = record.get("payload").cloned().unwrap_or(Value::Null);
    let field = |name: &str| payload.get(name).and_then(Value::as_str).unwrap_or_default();
    let entry = |kind, text: String| Entry {
        kind,
        at: at.clone(),
        text,
        name: String::new(),
        r#ref: String::new(),
        error: false,
    };

    let shown = match (record.get("type").and_then(Value::as_str), field("type")) {
        (Some("event_msg"), "user_message") => entry(EntryKind::Prompt, field("message").to_owned()),
        (Some("response_item"), "message") if field("role") == "assistant" => {
            entry(EntryKind::Reply, said_text(&payload))
        }
        (Some("response_item"), "reasoning") => {
            let summary = payload
                .get("summary")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| part.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            entry(EntryKind::Thinking, summary)
        }
        (Some("response_item"), "function_call" | "custom_tool_call" | "local_shell_call") => {
            let (name, input) = call(&payload);
            Entry {
                name,
                r#ref: field("call_id").to_owned(),
                ..entry(EntryKind::Tool, clip(&input, INPUT_CHARS))
            }
        }
        (Some("response_item"), "function_call_output" | "custom_tool_call_output") => Entry {
            r#ref: field("call_id").to_owned(),
            error: failed(payload.get("output")),
            ..entry(
                EntryKind::Result,
                clip(&output_text(payload.get("output")), RESULT_CHARS),
            )
        },
        (Some("event_msg"), "error" | "stream_error") => Entry {
            error: true,
            ..entry(EntryKind::Result, field("message").to_owned())
        },
        _ => return Vec::new(),
    };
    if shown.text.trim().is_empty() {
        return Vec::new();
    }

    vec![shown]
}

/// A call's tool and its input as one line. A shell call's input is its command line.
fn call(payload: &Value) -> (String, String) {
    let field = |name: &str| payload.get(name).and_then(Value::as_str).unwrap_or_default();
    if field("type") == "local_shell_call" {
        return ("local_shell".to_owned(), tool_input(payload.get("action")));
    }
    let arguments = payload.get("arguments").or_else(|| payload.get("input"));
    let input = match arguments {
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(parsed @ Value::Object(_)) => tool_input(Some(&parsed)),
            _ => text.clone(),
        },
        other => tool_input(other),
    };

    (field("name").to_owned(), input)
}

/// All that the agent sent a tool.
fn whole(payload: &Value) -> Value {
    match ["arguments", "input", "action"]
        .iter()
        .find_map(|name| payload.get(*name))
    {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone())),
        Some(other) => other.clone(),
        None => Value::Null,
    }
}

/// The exit code beside a tool's output, as older versions of Codex wrote it.
fn exit_code(output: Option<&Value>) -> Option<i64> {
    let parsed: Value = serde_json::from_str(output?.as_str()?).ok()?;
    parsed.pointer("/metadata/exit_code").and_then(Value::as_i64)
}

/// How Codex answers a call it did not carry out: there is no exit code and no failed item.
static NOT_DONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A(?:unsupported call: |unable to locate image |\w+ (?:verification )?failed\b[^\n]*:|\w+ is unavailable in )")
        .unwrap()
});

/// Whether a tool's output says it failed: a nonzero exit code in its metadata or its text, a
/// `success: false`, or Codex's own refusal.
fn failed(output: Option<&Value>) -> bool {
    let parsed = match output {
        Some(Value::String(text)) => {
            serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.clone()))
        }
        Some(other) => other.clone(),
        None => return false,
    };
    if let Some(code) = parsed.pointer("/metadata/exit_code").and_then(Value::as_i64) {
        return code != 0;
    }
    if parsed.get("success").and_then(Value::as_bool) == Some(false) {
        return true;
    }
    let text = match &parsed {
        Value::String(text) => text.as_str(),
        other => other.get("output").and_then(Value::as_str).unwrap_or_default(),
    };

    NOT_DONE.is_match(text)
        || EXIT
            .captures(text)
            .and_then(|found| found[1].parse::<i64>().ok())
            .is_some_and(|code| code != 0)
}

pub(super) fn output_text(output: Option<&Value>) -> String {
    match output {
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(fields)) => fields
                .get("output")
                .and_then(Value::as_str)
                .map_or_else(|| text.clone(), str::to_owned),
            _ => text.clone(),
        },
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn said_text(payload: &Value) -> String {
    payload
        .get("content")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn clip(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_owned();
    }
    let kept: String = text.chars().take(limit).collect();

    format!("{kept}\n... {} more characters", count - limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::agent_sessions::{insights, metrics};
    use crate::models::Tested;

    const ROLLOUT: &str = include_str!("../../../tests/fixtures/sessions/codex.jsonl");
    const PATH: &str = ".codex/sessions/2026/12/16/rollout-2026-12-16T19-35-36-01a2805a.jsonl";

    fn lines() -> Vec<String> {
        ROLLOUT.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_codex_session_gives_its_prompts_tools_tokens_and_outcome() {
        let parsed = parse(PATH, lines()).expect("a session");

        assert_eq!(parsed.key, "01a2805a-60b2-7480-a974-0625b714b290");
        assert_eq!(parsed.title.as_deref(), Some("Make the build pass"));
        let prompts = parsed
            .events
            .iter()
            .filter(|event| matches!(event.what, What::Prompt(_)))
            .count();
        assert_eq!(prompts, 2);

        let metrics = metrics::of(&parsed.events);
        assert_eq!(metrics.models, ["gpt-5.5"]);
        assert_eq!((metrics.input_tokens, metrics.output_tokens), (31554, 44));
        assert_eq!(metrics.tool_calls, 3);
        assert_eq!(metrics.tool_errors, 1);
        assert_eq!(metrics.retries, 1);
        assert_eq!(metrics.commits, 1);
        assert!(metrics.pushed_branch);
        assert_eq!(metrics.errors, 1);
        assert_eq!(metrics.cost_usd, None);
    }

    #[test]
    fn each_token_count_that_grew_is_one_turn_without_cache_writes_or_a_price() {
        let parsed = parse(PATH, lines()).expect("a session");

        let turns: Vec<&Turn> = parsed
            .events
            .iter()
            .filter_map(|event| match &event.what {
                What::Turn(turn) => Some(turn),
                _ => None,
            })
            .collect();
        assert_eq!(
            turns,
            [
                &Turn {
                    model: Some("gpt-5.5".into()),
                    input: 15_722,
                    output: 39,
                    ..Turn::default()
                },
                &Turn {
                    model: Some("gpt-5.5".into()),
                    input: 113,
                    cache_read: 15_719,
                    output: 5,
                    ..Turn::default()
                },
            ],
            "a repeated count is no turn, and cached input is read from the cache"
        );

        let metrics = metrics::of(&parsed.events);
        assert_eq!((metrics.input_tokens, metrics.output_tokens), (31554, 44));
        assert_eq!(metrics.turns, 2);
        assert_eq!((metrics.context_tokens, metrics.peak_context_tokens), (15_832, 15_832));
        assert_eq!((metrics.cache_read_tokens, metrics.cache_write_tokens), (15_719, 0));
        assert!(metrics.rebuilds.is_empty());
        assert_eq!(metrics.last_turn_cost_usd, None);
        assert_eq!(metrics.turn_cost_usd, None);
        assert_eq!(metrics.over_200k_share, None);
    }

    #[test]
    fn a_page_shows_prompts_replies_reasoning_calls_and_outputs() {
        let kinds: Vec<EntryKind> = lines()
            .iter()
            .flat_map(|line| entries(line))
            .map(|entry| entry.kind)
            .collect();

        assert_eq!(
            kinds,
            [
                EntryKind::Prompt,
                EntryKind::Thinking,
                EntryKind::Tool,
                EntryKind::Result,
                EntryKind::Tool,
                EntryKind::Result,
                EntryKind::Tool,
                EntryKind::Result,
                EntryKind::Reply,
                EntryKind::Result,
                EntryKind::Prompt,
            ]
        );
        let failed: Vec<bool> = lines()
            .iter()
            .flat_map(|line| entries(line))
            .filter(|entry| entry.kind == EntryKind::Result)
            .map(|entry| entry.error)
            .collect();
        assert_eq!(failed, [true, false, false, true]);
    }

    /// The records of Codex 0.174, as `codex exec` writes them.
    #[test]
    fn a_rollout_tells_its_modes_its_turns_and_how_a_long_command_ended() {
        let rollout = r#"{"timestamp":"2026-12-22T19:00:00Z","type":"session_meta","payload":{"id":"c-1","cli_version":"0.174.0"}}
{"timestamp":"2026-12-22T19:00:00Z","type":"event_msg","payload":{"type":"task_started","collaboration_mode_kind":"plan"}}
{"timestamp":"2026-12-22T19:00:00Z","type":"turn_context","payload":{"model":"gpt-5.5","effort":"high","approval_policy":"on-request","sandbox_policy":{"type":"workspace-write","network_access":false}}}
{"timestamp":"2026-12-22T19:00:00Z","type":"event_msg","payload":{"type":"user_message","message":"Fix it"}}
{"timestamp":"2026-12-22T19:00:05Z","type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":"*** Begin Patch","call_id":"c1"}}
{"timestamp":"2026-12-22T19:00:06Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":"Exit code: 0\nOutput:\nSuccess."}}
{"timestamp":"2026-12-22T19:00:08Z","type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cargo test\"}","call_id":"c2"}}
{"timestamp":"2026-12-22T19:00:18Z","type":"response_item","payload":{"type":"function_call_output","call_id":"c2","output":"Chunk ID: 6463eb\nWall time: 10 seconds\nProcess running with session ID 54416\nOutput:\n"}}
{"timestamp":"2026-12-22T19:00:30Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"CommandExecution","id":"c2","status":"failed","exit_code":101,"aggregated_output":"running 1 test\n"}}}
{"timestamp":"2026-12-22T19:00:31Z","type":"response_item","payload":{"type":"function_call","namespace":"mcp__github","name":"create_pull_request","arguments":"{}","call_id":"c3"}}
{"timestamp":"2026-12-22T19:00:32Z","type":"response_item","payload":{"type":"function_call_output","call_id":"c3","output":"{}"}}
{"timestamp":"2026-12-22T19:00:33Z","type":"event_msg","payload":{"type":"task_complete"}}
{"timestamp":"2026-12-22T19:01:33Z","type":"event_msg","payload":{"type":"user_message","message":"Go on"}}
{"timestamp":"2026-12-22T19:01:40Z","type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}"#;
        let parsed = parse(PATH, rollout.lines().map(str::to_owned)).expect("a session");
        let metrics = metrics::of(&parsed.events);
        let (facts, _) = insights::of(&parsed, &metrics);

        assert_eq!(
            facts,
            insights::Facts {
                effort: Some("high".into()),
                permission_mode: Some("workspace-write".into()),
                plan_mode: Some(true),
                cli_version: Some("0.174.0".into()),
                model_seconds: Some(5 + 2 + 13 + 1 + 7),
                tool_seconds: Some(1 + 10 + 1),
                waiting_seconds: Some(60),
                interruptions: Some(1),
                tested: Some(Tested::Failed),
                loops: 0,
            }
        );
        assert!(metrics.pull_opened);
    }

    #[test]
    fn only_a_rollout_is_a_session() {
        assert!(is_session(PATH));
        assert!(!is_session(".codex/sessions/2026/history.jsonl"));
        assert!(!is_session(".claude/projects/rollout-x.jsonl"));
    }
}
