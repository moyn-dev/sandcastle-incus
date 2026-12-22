//! What a session's calls are counted under, for the calls that fail most.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use super::tools::{is_shell, mcp_tool};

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
