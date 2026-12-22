//! What a tool call is and what its result says, for every agent in the names each one uses. The
//! parsers ask this once per call, so nothing after them looks at a tool's name again.

use std::collections::BTreeMap;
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

/// How often a call was made and failed, under its [`call_name`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallCount {
    pub name: String,
    pub calls: i64,
    pub failures: i64,
}

/// The counts with one entry a name, by name.
pub fn merged(counts: impl IntoIterator<Item = CallCount>) -> Vec<CallCount> {
    let mut by_name: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for count in counts {
        let sum = by_name.entry(count.name).or_default();
        sum.0 += count.calls;
        sum.1 += count.failures;
    }

    by_name
        .into_iter()
        .map(|(name, (calls, failures))| CallCount { name, calls, failures })
        .collect()
}

/// The longest name of a call.
const CALL_NAME_CHARS: usize = 60;

/// Programs whose first arguments say what they do, with how many of them a name keeps. The
/// arguments of any other program can be anything, a path or a password, so its name is the
/// program alone.
const SUBCOMMANDS: &[(&str, usize)] = &[
    ("apt-get", 1),
    ("brew", 1),
    ("bun", 1),
    ("cargo", 1),
    ("composer", 1),
    ("deno", 1),
    ("docker", 1),
    ("dotnet", 1),
    ("gh", 2),
    ("git", 1),
    ("go", 1),
    ("incus", 1),
    ("just", 1),
    ("kubectl", 1),
    ("laravel", 1),
    ("make", 1),
    ("mise", 1),
    ("npm", 1),
    ("php", 1),
    ("pip", 1),
    ("pnpm", 1),
    ("poetry", 1),
    ("sc", 1),
    ("sc-adm", 1),
    ("systemctl", 1),
    ("terraform", 1),
    ("uv", 1),
    ("yarn", 1),
];

/// Words after which the next one says what runs: `npm run check`, `docker compose up`.
const LEADING: [&str; 6] = ["run", "run-script", "exec", "compose", "artisan", "r"];

/// Flags whose value is the next word.
const VALUE_FLAGS: [&str; 8] = [
    "-C",
    "-c",
    "-R",
    "--repo",
    "--prefix",
    "--dir",
    "--manifest-path",
    "--project",
];

/// Commands that only prepare the one after them.
const PREPARES: [&str; 8] = ["cd", "export", "set", "source", ".", "pushd", "mkdir", "echo"];

/// A call's name for counting: its tool, or for a shell the program that runs and what it is told to
/// do, such as `cargo test` or `gh pr create`. Never a whole command line. `cd kitchen && cargo
/// test archive` is `cargo test`: what only prepares the command is left out.
pub fn call_name(tool: &str, input: &str) -> String {
    let name = if is_shell(tool) {
        command_name(input)
    } else {
        match mcp_tool(tool) {
            Some((server, own)) => format!("{server} {own}"),
            None => tool.to_owned(),
        }
    };

    name.chars().take(CALL_NAME_CHARS).collect()
}

fn command_name(line: &str) -> String {
    static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&&|\|\||;|\n").unwrap());
    static SHELL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^\s*(?:\S*/)?(?:ba|z|da)?sh\s+-l?c\s+["']?"#).unwrap());

    let line = SHELL.replace(line, "");
    let mut prepares = None;
    for command in SPLIT.split(&line) {
        match simple_command_name(command) {
            Some(name) if PREPARES.contains(&name.as_str()) => prepares = prepares.or(Some(name)),
            Some(name) => return name,
            None => {}
        }
    }

    prepares.unwrap_or_else(|| "shell".to_owned())
}

/// `None` for an empty command, a comment, and one whose start is no program's name.
fn simple_command_name(command: &str) -> Option<String> {
    static PROGRAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[A-Za-z][A-Za-z0-9_+.-]{0,39}|\.)$").unwrap());
    static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").unwrap());
    static DURATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+[smhd]?$").unwrap());
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9:_-]{0,30}$").unwrap());

    let mut words = command.split_whitespace().peekable();
    let mut wrapped = false;
    let program = loop {
        let word = words.next()?;
        if word.starts_with('#') {
            return None;
        }
        if ASSIGNMENT.is_match(word) {
            // A quoted value can go on in the next word, and must not be taken for the program.
            if word.matches(['"', '\'']).count() % 2 == 1 {
                return None;
            }
            continue;
        }
        if matches!(
            word,
            "env" | "sudo" | "time" | "nice" | "timeout" | "exec" | "(" | "{" | "!"
        ) {
            wrapped = true;
            continue;
        }
        if wrapped && (word.starts_with('-') || DURATION.is_match(word)) {
            continue;
        }
        break word.trim_start_matches('(');
    };
    let program = program.rsplit('/').next().unwrap_or_default();
    if !PROGRAM.is_match(program) {
        return None;
    }

    let mut name = program.to_owned();
    let mut wanted = SUBCOMMANDS
        .iter()
        .find(|(known, _)| *known == program)
        .map_or(0, |(_, count)| *count);
    while wanted > 0 {
        let Some(word) = words.next() else { break };
        if VALUE_FLAGS.contains(&word) {
            words.next();
            continue;
        }
        if word.starts_with(['-', '+']) {
            continue;
        }
        let word = word.trim_end_matches(['"', '\'']);
        if !WORD.is_match(word) {
            break;
        }
        name.push(' ');
        name.push_str(word);
        if !LEADING.contains(&word) {
            wanted -= 1;
        }
    }

    Some(name)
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
    fn a_call_is_named_by_its_tool_or_its_commands_first_words() {
        for (tool, input, name) in [
            ("Edit", "/work/a.rs", "Edit"),
            ("mcp__t3-code__pull_request_create", "{}", "t3-code pull_request_create"),
            ("Bash", "cargo test archive -- --nocapture", "cargo test"),
            (
                "Bash",
                "cd kitchen && cargo +nightly test archive 2>&1 | tail",
                "cargo test",
            ),
            ("Bash", "export A=1\ncargo clippy", "cargo clippy"),
            (
                "Bash",
                "TOKEN=hunter2 timeout 60 npm --prefix kitchen run check",
                "npm run check",
            ),
            ("Bash", "gh pr create --title 'Hide the secret'", "gh pr create"),
            ("Bash", "git -C /work commit -m secret", "git commit"),
            ("Bash", "docker compose up -d", "docker compose up"),
            ("shell", "bash -lc 'go test ./...'", "go test"),
            ("Bash", "mysql -phunter2 -u root", "mysql"),
            ("Bash", "grep -rn hunter2 .", "grep"),
            ("Bash", "/work/bin/deploy production", "deploy"),
            ("Bash", "cd /work", "cd"),
            ("Bash", "PASSWORD='two words' ls", "shell"),
            ("Bash", "$(secret)", "shell"),
        ] {
            assert_eq!(call_name(tool, input), name, "{tool} {input}");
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
