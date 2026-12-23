//! What a tool call is and what its result says, for every agent in the names each one uses. The
//! parsers ask this once per call, so nothing after them looks at a tool's name again. What a
//! command line does is `commands`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::commands::{Line, Outcome, Said};
use super::runners::Report;

/// What a tool call does, as far as an insight tells calls apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolKind {
    /// A command line.
    Shell(Box<Line>),
    /// Changes a file.
    Edit,
    /// Reads a file.
    Read { file: String },
    /// Asks the person something and waits for the answer.
    Question,
    /// Certainly runs no command.
    Other,
    /// May run commands of its own: a subagent, a skill, a server's tool.
    Unsure,
}

impl ToolKind {
    /// The kind of a call of `name`, whose input is `shown` as one line.
    pub fn of(name: &str, shown: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        // The tool's own name, without the server or namespace before it.
        let own = mcp_tool(&lower).map_or(lower.as_str(), |(_, tool)| tool);
        match own {
            "askuserquestion" | "exitplanmode" | "request_user_input" | "request_secret" => return Self::Question,
            "edit"
            | "multiedit"
            | "write"
            | "notebookedit"
            | "file_change"
            | "apply_patch"
            | "write_file"
            | "write_to_file"
            | "edit_file"
            | "create_file"
            | "replace_file_content"
            | "multi_replace_file_content" => {
                return Self::Edit;
            }
            "read" | "read_file" | "view_file" if !shown.trim().is_empty() => {
                return Self::Read { file: shown.to_owned() };
            }
            _ => {}
        }
        if is_shell(name) {
            return Self::Shell(Box::new(Line::of(shown)));
        }

        if runs_nothing(&lower, own) {
            Self::Other
        } else {
            Self::Unsure
        }
    }
}

/// Whether a tool only reads, notes, waits or talks to a service. Any other may run commands.
fn runs_nothing(name: &str, own: &str) -> bool {
    const TOOLS: [&str; 26] = [
        "enterplanmode",
        "glob",
        "grep",
        "grep_search",
        "list_dir",
        "list_directory",
        "ls",
        "read",
        "read_file",
        "search_file_content",
        "taskcreate",
        "taskget",
        "tasklist",
        "taskoutput",
        "taskstop",
        "taskupdate",
        "todoread",
        "todowrite",
        "toolsearch",
        "update_plan",
        "view_file",
        "view_image",
        "web_fetch",
        "web_search",
        "webfetch",
        "websearch",
    ];
    const OF_T3: [&str; 14] = [
        "ci_logs",
        "comment_on_issue",
        "create_issue",
        "html_",
        "link_",
        "list_",
        "orchestrator_capabilities",
        "pull_request_",
        "read_",
        "send_to_user",
        "t3_background_wait",
        "t3_thread_read",
        "unwatch_",
        "watch_",
    ];
    let of_t3 = matches!(mcp_tool(name), Some(("t3-code" | "t3_code", _)));

    TOOLS.contains(&own) || (of_t3 && OF_T3.iter().any(|start| own.starts_with(start)))
}

/// Whether a tool runs command lines.
pub(super) fn is_shell(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["bash", "shell", "exec", "command"]
        .iter()
        .any(|word| name.contains(word))
}

/// The server and the tool of an MCP call: `mcp__t3-code__pull_request_create` as Claude Code
/// names it and Codex records it, `t3-code.pull_request_create` as T3 names a call of Codex.
pub(super) fn mcp_tool(name: &str) -> Option<(&str, &str)> {
    match name.strip_prefix("mcp__") {
        Some(rest) => rest.rsplit_once("__"),
        None => name.rsplit_once('.'),
    }
    .filter(|(server, tool)| !server.is_empty() && !tool.is_empty())
}

/// What a call does to the outcome: a command line by what it runs, and the pull request tools of
/// T3 and GitHub by their names. A merge with `auto` is only armed.
pub fn outcomes(name: &str, kind: &ToolKind, whole: &Value) -> Vec<Outcome> {
    let lower = name.to_ascii_lowercase().replace('-', "_");
    let found = match mcp_tool(&lower) {
        Some(("t3_code", "pull_request_create")) => Outcome::PullCreate,
        Some(("t3_code", "pull_request_merge")) => Outcome::PullMerge,
        Some((server, "create_pull_request")) if server.contains("github") => Outcome::PullCreate,
        Some((server, "merge_pull_request")) if server.contains("github") => Outcome::PullMerge,
        _ => {
            return match kind {
                ToolKind::Shell(line) => line.outcomes.clone(),
                _ => Vec::new(),
            };
        }
    };
    let armed = found == Outcome::PullMerge
        && whole
            .get("auto")
            .is_some_and(|auto| *auto != Value::Bool(false) && !auto.is_null());

    if armed { Vec::new() } else { vec![found] }
}

/// The outcomes that the end of a call proves: a command line's by [`Line::done`], another tool's when
/// the call succeeded.
pub fn done(kind: &ToolKind, outcomes: &[Outcome], output: &Output) -> Vec<Outcome> {
    match kind {
        ToolKind::Shell(line) => line.done(output),
        _ if output.succeeded() => outcomes.to_vec(),
        _ => Vec::new(),
    }
}

/// The identity of a call: its tool and its whole input, of which `shown` may be only a part. Of a
/// command line it is the line: what the agent says about it differs from call to call.
pub fn identity(name: &str, kind: &ToolKind, shown: &str, whole: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    match kind {
        ToolKind::Shell(_) => shown.hash(&mut hasher),
        _ => whole.to_string().hash(&mut hasher),
    }

    hasher.finish()
}

static EXIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)\A(?:Error: )?(?:Exit code:?|Command exited with code) (-?\d+)|^Process exited with code (-?\d+)")
        .unwrap()
});
/// Something else than the command ended it.
static STOPPED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?mi)^\W*(?:error: )?(?:command timed out|command was aborted|aborted by user|\[?request interrupted)")
        .unwrap()
});
/// It ran until then.
static STOPPED_LATER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?mi)^\W*(?:error: )?(?:command timed out|aborted by user after)").unwrap());
static PRINTED_TO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:Output is being written to|Full output saved to): (\S+)").unwrap());

/// What a result's text says, without the text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// Characters the result put into the context.
    pub chars: i64,
    /// The command still runs: how it ends is not in this result.
    pub running: bool,
    /// The record shows that the command started. A call that was denied, or that nobody approved, did
    /// not.
    pub began: bool,
    /// It did not end by itself: interrupted, cancelled, timed out.
    pub stopped: bool,
    /// The exit code of the whole command line. `None` when it is not known; never 0 by default.
    pub exit: Option<i64>,
    /// The person did not let the call run.
    pub refused: bool,
    /// The agent was shown only a part of what the command printed.
    pub cut: bool,
    /// The file all of it is in.
    pub file: Option<String>,
    /// The test summaries in it.
    pub report: Report,
    /// What git and gh say in it.
    pub said: Said,
}

impl Output {
    /// `exit` is the exit code the record has beside the text, which else may say it.
    pub fn of(failed: bool, exit: Option<i64>, text: &str) -> Self {
        let start: String = text.chars().take(1000).collect();
        let running = start.starts_with("Command running in background with ID")
            || start.contains("was moved to the background (ID:")
            || start.contains("\nProcess running with session ID");
        let told = || {
            let found = EXIT.captures(&start)?;
            found.get(1).or(found.get(2))?.as_str().parse().ok()
        };
        let exit = exit.or_else(told).filter(|_| !running);

        Self {
            chars: chars(text),
            running,
            began: running || exit.is_some() || STOPPED_LATER.is_match(&start),
            stopped: STOPPED.is_match(&start),
            exit,
            refused: failed && start.starts_with("The user doesn't want to"),
            cut: ["<persisted-output>", "[… earlier output omitted"]
                .iter()
                .any(|mark| start.trim_start().starts_with(mark)),
            file: PRINTED_TO
                .captures(&start)
                .map(|found| found[1].trim_end_matches('.').to_owned()),
            report: Report::of(text),
            said: Said::of(text),
        }
    }

    /// The call ended by itself, and nothing says that it failed.
    pub fn succeeded(&self) -> bool {
        !(self.running || self.stopped || self.refused) && self.exit.is_none_or(|code| code == 0)
    }
}

pub fn chars(text: &str) -> i64 {
    i64::try_from(text.chars().count()).unwrap_or(i64::MAX)
}

/// The text inside a JSON value, without pictures and other data that is not read as text.
pub fn json_text(value: &Value) -> String {
    fn add(value: &Value, text: &mut String) {
        match value {
            Value::String(part) => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(part);
            }
            Value::Array(parts) => parts.iter().for_each(|part| add(part, text)),
            Value::Object(fields) => fields
                .iter()
                // T3 keeps an MCP answer twice: as content and as `structuredContent`.
                .filter(|(name, _)| {
                    !matches!(
                        name.as_str(),
                        "data" | "base64" | "structuredContent" | "_meta" | "type"
                    )
                })
                .for_each(|(_, part)| add(part, text)),
            _ => {}
        }
    }
    let mut text = String::new();
    add(value, &mut text);

    text
}

/// What differs between two runs that fail alike: how long they took, when, and where in memory
/// or on the process list.
static VARIES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\x1b\[[0-9;]*[A-Za-z]|\b\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d\S*|\b\d\d:\d\d:\d\d(?:\.\d+)?|0x[0-9a-fA-F]+|\b\d+(?:\.\d+)?\s?(?:ns|µs|us|ms|s|secs?|seconds?|m|mins?|minutes?)\b|\b\d{5,}\b|Chunk ID: \w+",
    )
    .unwrap()
});

/// How much of a failure's text is compared, at each end.
const FAILURE_CHARS: usize = 2000;

/// A failure's text as failures are compared by: what varies between two runs taken out, and only
/// both ends of a long one. It is not redacted, so it must never be stored.
pub fn failure(text: &str) -> String {
    let count = text.chars().count();
    let ends: String = if count > 2 * FAILURE_CHARS {
        text.chars()
            .take(FAILURE_CHARS)
            .chain(text.chars().skip(count - FAILURE_CHARS))
            .collect()
    } else {
        text.to_owned()
    };

    VARIES
        .replace_all(&ends, "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_agents_tools_are_told_apart() {
        for (name, input, tests) in [
            ("Bash", "ls", false),
            ("command_execution", "go test ./...", true),
            ("run_command", "cat note.txt", false),
            ("shell", "bash -lc cargo test", true),
        ] {
            let ToolKind::Shell(line) = ToolKind::of(name, input) else {
                panic!("{name} is a shell");
            };
            assert_eq!(line.test.is_some(), tests, "{name} {input}");
        }
        let ToolKind::Shell(line) = ToolKind::of("exec_command", "apply_patch <<'E'\n*** Begin Patch\nE\n") else {
            panic!("a shell");
        };
        assert!(line.patches && !line.may_test);
        for (name, input) in [
            ("Edit", "/work/a.rs"),
            ("file_change", "a.rs"),
            ("apply_patch", "*** Begin Patch"),
        ] {
            assert_eq!(ToolKind::of(name, input), ToolKind::Edit, "{name}");
        }
        for name in ["AskUserQuestion", "mcp__t3-code__request_secret"] {
            assert_eq!(ToolKind::of(name, "{}"), ToolKind::Question, "{name}");
        }
        for name in [
            "Grep",
            "WebFetch",
            "mcp__t3-code__link_pull_request",
            "t3-code.pull_request_read",
        ] {
            assert_eq!(ToolKind::of(name, "cargo test"), ToolKind::Other, "{name}");
        }
        for name in [
            "Agent",
            "Skill",
            "subagent",
            "mcp__t3-code__delegate_task",
            "mcp__x__read_file_and_run",
        ] {
            assert_eq!(ToolKind::of(name, "{}"), ToolKind::Unsure, "{name}");
        }
    }

    #[test]
    fn an_output_says_how_its_command_ended() {
        let of = |failed, text: &str| Output::of(failed, None, text);

        assert_eq!(of(false, "done").exit, None, "an unknown exit is never 0");
        assert_eq!(of(true, "Exit code 101\nno").exit, Some(101));
        assert_eq!(of(true, "Error: Exit code 2").exit, Some(2));
        assert_eq!(
            of(false, "Command exited with code 0.\n\nCommand output:").exit,
            Some(0)
        );
        assert_eq!(
            of(true, "Chunk ID: a\nProcess exited with code 3\nOutput:").exit,
            Some(3)
        );
        for text in [
            "Exit code 143\nCommand timed out after 2m 0s",
            "aborted by user after 3.2s",
            "Wall time: 3.2 seconds\naborted by user",
            "[Request interrupted by user for tool use]",
        ] {
            let output = of(false, text);
            assert!(output.stopped && !output.succeeded(), "{text}");
        }
        assert!(
            of(
                false,
                "Chunk ID: a\nWall time: 0.2 seconds\nProcess running with session ID 5\n"
            )
            .running
        );
        let started = of(
            false,
            "Command running in background with ID: b1. Output is being written to: /tmp/b1.output. You",
        );
        assert_eq!(
            (started.running, started.exit, started.file.as_deref()),
            (true, None, Some("/tmp/b1.output"))
        );
        assert!(!started.succeeded());
    }

    #[test]
    fn two_failures_are_the_same_but_for_times_and_numbers_that_vary() {
        assert_eq!(
            failure("thread 'a' (12345) panicked\nfinished in 0.12s"),
            failure("thread 'a' (67890) panicked\nfinished in 1.5s")
        );
        assert_ne!(failure("expected 200, got 404"), failure("expected 200, got 500"));
    }

    #[test]
    fn the_text_of_a_json_value_leaves_out_pictures() {
        let value = serde_json::json!({"type": "image", "file": {"base64": "AAAA"}, "content": [{"text": "seen"}]});

        assert_eq!(json_text(&value), "seen");
    }
}
