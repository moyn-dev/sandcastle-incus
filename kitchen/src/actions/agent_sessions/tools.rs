//! What a tool call is and what its result says, for every agent in the names each one uses. The
//! parsers ask this once per call, so nothing after them looks at a tool's name again.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// What a tool call does, as far as an insight tells calls apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolKind {
    /// A command line. `tests` when it runs a test suite or a project's own checks.
    Shell {
        tests: bool,
    },
    /// Changes a file.
    Edit,
    /// Reads the file at this path.
    Read(String),
    /// Asks the person something and waits for the answer.
    Question,
    Other,
}

impl ToolKind {
    /// The kind of a call of `name`, whose input is `input` as one line.
    pub fn of(name: &str, input: &str) -> Self {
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
            "read" | "read_file" | "view_file" if !input.trim().is_empty() => return Self::Read(input.to_owned()),
            _ => {}
        }
        if !is_shell(name) {
            return Self::Other;
        }
        // Codex can send its patch through a shell.
        if input.contains("*** Begin Patch") {
            return Self::Edit;
        }

        Self::Shell {
            tests: runs_tests(input),
        }
    }
}

/// Whether a tool runs command lines.
pub fn is_shell(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["bash", "shell", "exec", "command"]
        .iter()
        .any(|word| name.contains(word))
}

/// The server and the tool of an MCP call: `mcp__t3-code__pull_request_create` as Claude Code
/// names it and Codex records it, `t3-code.pull_request_create` as T3 names a call of Codex.
pub fn mcp_tool(name: &str) -> Option<(&str, &str)> {
    match name.strip_prefix("mcp__") {
        Some(rest) => rest.rsplit_once("__"),
        None => name.rsplit_once('.'),
    }
    .filter(|(server, tool)| !server.is_empty() && !tool.is_empty())
}

/// A test runner or a project's own check, where a command starts: at the start of the line, after
/// `&&`, `;`, `|` or `(`, or after a wrapper such as `env`, `timeout 60` or `bash -lc`.
static TESTS: LazyLock<Regex> = LazyLock::new(|| {
    let start = r#"(?m)(?:^|[;&|(]|\b(?:do|then|time|env|sudo|nice|exec)\s|\b(?:ba|da|z)?sh\s+-l?c\s+["']?|\btimeout\s+(?:-\S+\s+)*\S+\s)\s*(?:[A-Za-z_][A-Za-z0-9_]*=\S*\s+)*"#;
    let runners = [
        r"cargo\s+(?:\+\S+\s+)?(?:nextest\s+run|test|t)\b",
        r"go\s+test\b",
        r"(?:npm|pnpm|yarn|bun)\s+(?:-\S+\s+)*(?:run\s+|run-script\s+)?[\w:.-]*(?:test|check|verify)[\w:.-]*",
        r"(?:npx\s+|pnpm\s+(?:exec|dlx)\s+|bunx\s+)?(?:\S*/)?(?:vitest|jest|mocha|playwright\s+test|cypress\s+run)\b",
        r"(?:uv\s+run\s+|poetry\s+run\s+)?(?:python3?\s+-m\s+)?(?:\S*/)?(?:pytest|unittest|tox|nox)\b",
        r"(?:\S*/)?(?:phpunit|pest|rspec|ctest|bats)\b",
        r"php\s+artisan\s+test\b",
        r"composer\s+(?:run\s+)?[\w:.-]*test[\w:.-]*",
        r"(?:bundle\s+exec\s+)?(?:bin/)?(?:rails|rake)\s+test\b",
        r"(?:mix|dotnet|deno|swift|zig|laravel)\s+test\b",
        r"(?:\./)?(?:mvnw?|gradlew?)\s+(?:\S+\s+)*?\S*(?:test|check|verify)\b",
        r"(?:make|just)\s+(?:-\S+\s+)*[\w:.-]*(?:test|check|verify)[\w:.-]*",
        r"mise\s+(?:run|r)\s+[\w:.-]*(?:test|check|verify)[\w:.-]*",
    ]
    .join("|");

    Regex::new(&format!("{start}(?:{runners})")).expect("the test command pattern compiles")
});

/// A run that runs no test.
static NO_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s--(?:no-run|list|help|version)\b").unwrap());

fn runs_tests(command: &str) -> bool {
    TESTS.is_match(command) && !NO_RUN.is_match(command)
}

/// What a test runner prints when a test failed. A command such as `cargo test | tail` ends well
/// whatever the tests did, so its exit code alone says nothing.
static TESTS_FAILED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^test result: FAILED|^error: test failed|^error: could not compile|^--- FAIL|^FAIL\b|^FAILED\b|\b[1-9]\d* (?:tests? )?failed\b",
    )
    .unwrap()
});

/// What a result's text says, without the text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Output {
    /// Characters the result put into the context.
    pub chars: i64,
    /// The command still runs: how it ends is not in this result.
    pub running: bool,
    /// The text is a test run's in which a test failed.
    pub failed_tests: bool,
}

impl Output {
    pub fn of(text: &str) -> Self {
        let head = text.get(..400).unwrap_or(text);

        Self {
            chars: chars(text),
            running: head.starts_with("Command running in background with ID")
                || head.contains("was moved to the background (ID:")
                || head.contains("\nProcess running with session ID"),
            failed_tests: TESTS_FAILED.is_match(text),
        }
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
        let read = |path: &str| ToolKind::Read(path.to_owned());
        for (name, input, kind) in [
            ("Bash", "ls", ToolKind::Shell { tests: false }),
            ("command_execution", "go test ./...", ToolKind::Shell { tests: true }),
            ("run_command", "cat note.txt", ToolKind::Shell { tests: false }),
            ("shell", "bash -lc cargo test", ToolKind::Shell { tests: true }),
            ("exec_command", "apply_patch <<'E'\n*** Begin Patch\nE", ToolKind::Edit),
            ("Edit", "/work/a.rs", ToolKind::Edit),
            ("file_change", "a.rs", ToolKind::Edit),
            ("apply_patch", "*** Begin Patch", ToolKind::Edit),
            ("Read", "/work/a.rs", read("/work/a.rs")),
            ("read_file", "a.rs", read("a.rs")),
            ("AskUserQuestion", "{}", ToolKind::Question),
            ("mcp__t3-code__request_secret", "PAT", ToolKind::Question),
            ("Grep", "cargo test", ToolKind::Other),
        ] {
            assert_eq!(ToolKind::of(name, input), kind, "{name} {input}");
        }
    }

    #[test]
    fn a_test_run_is_known_by_the_command_not_by_its_mention() {
        for command in [
            "cargo test",
            "cd kitchen && cargo test session 2>&1 | tail -5",
            "RUST_LOG=debug cargo nextest run",
            "timeout 60 go test ./...",
            "npm run types:check",
            "npx vitest run",
            "python3 -m pytest -q",
            "mise run kitchen:test",
            "make test",
            "bash -c 'npm test'",
        ] {
            assert!(runs_tests(command), "{command}");
        }
        for command in [
            "git commit -m 'cargo test passes'",
            "grep -rn 'cargo test' docs",
            "grep -c 'cargo test' docs/e2e.md",
            "cargo test --no-run",
            "cargo build",
            "ls tests",
            "cat package.json",
        ] {
            assert!(!runs_tests(command), "{command}");
        }
    }

    #[test]
    fn an_output_says_whether_it_still_runs_and_whether_a_test_failed() {
        assert!(Output::of("running 2 tests\ntest result: FAILED. 1 passed; 1 failed").failed_tests);
        assert!(!Output::of("test result: ok. 10 passed; 0 failed; 0 ignored").failed_tests);
        assert!(Output::of("Command running in background with ID: b1. Output is").running);
        assert!(Output::of("Chunk ID: a\nWall time: 0.2 seconds\nProcess running with session ID 5\n").running);
        assert!(!Output::of("done").running);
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
