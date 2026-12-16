//! `src/actions/activity.py`, the script the sampler sends to a Box, run with the real
//! `python3` against a home directory built from `tests/fixtures/activity/`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/activity");
const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/actions/activity.py");

const CLAUDE_SESSION: &str = ".claude/projects/-work/0b7c.jsonl";
const CODEX_ROLLOUT: &str = ".codex/sessions/2026/12/16/rollout-2026-12-16T19-35-36-01a2805a.jsonl";

struct Home(PathBuf);

impl Home {
    fn empty(name: &str) -> Home {
        let path = std::env::temp_dir().join(format!("kitchen-activity-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Home(path)
    }

    /// A Box that used all three agents, with T3.
    fn of_a_box(name: &str) -> Home {
        let home = Home::empty(name);
        home.copy("claude-session.jsonl", CLAUDE_SESSION);
        home.copy(
            "claude-subagent.jsonl",
            ".claude/projects/-work/0b7c/subagents/agent-a1.jsonl",
        );
        home.copy("codex-rollout.jsonl", CODEX_ROLLOUT);
        home.sqlite(
            "agy.sql",
            ".gemini/antigravity-cli/conversations/b22d08c1-4d85-4c05-adcd-ca3406ac81cb.db",
        );
        home.sqlite("t3.sql", ".t3/userdata/statev2.sqlite");
        home
    }

    fn file(&self, relative: &str) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn copy(&self, fixture: &str, relative: &str) {
        fs::copy(Path::new(FIXTURES).join(fixture), self.file(relative)).unwrap();
    }

    fn append(&self, relative: &str, text: &str) {
        let mut file = fs::OpenOptions::new().append(true).open(self.0.join(relative)).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn sqlite(&self, fixture: &str, relative: &str) {
        let status = Command::new("python3")
            .args([
                "-c",
                "import sqlite3, sys; c = sqlite3.connect(sys.argv[2]); \
                 c.executescript(open(sys.argv[1]).read()); c.commit()",
            ])
            .arg(Path::new(FIXTURES).join(fixture))
            .arg(self.file(relative))
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// Runs the script as the sampler does: `python3 -` with the script on stdin.
    fn activity(&self) -> Value {
        let mut child = Command::new("python3")
            .arg("-")
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("python3 runs");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&fs::read(SCRIPT).unwrap())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success() && stderr.is_empty(), "{stderr}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1, "one JSON object: {stdout}");
        serde_json::from_str(&stdout).unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn of_a_box(claude: (u64, u64), codex: (u64, u64)) -> Value {
    json!({
        "agents": {
            "claude": {"input": claude.0, "output": claude.1},
            "codex": {"input": codex.0, "output": codex.1},
            "agy": {"input": 32138, "output": 135},
        },
        "tool_calls": 5,
        "tool_errors": 2,
        "prompts": 1,
        "last_prompt": {"at": "2026-12-16T19:00:00.000Z", "text": "Fix the failing test"},
        "last_tool": {
            "at": "2026-12-16T19:00:11.000Z",
            "kind": "command_execution",
            "text": "cd /work && cargo clippy --all-targets -- -D warnings",
            "failed": true,
        },
    })
}

#[test]
fn a_box_that_used_every_agent_reports_each_agents_tokens_and_t3s_activity() {
    let home = Home::of_a_box("every-agent");

    // Claude: msg_A once although written twice, msg_B, and the subagent's msg_C.
    // agy: 18206 uncached and 13932 read from the cache, as agy's own summary has it.
    assert_eq!(home.activity(), of_a_box((2245, 16), (31554, 44)));
}

#[test]
fn a_second_run_counts_only_what_was_appended() {
    let home = Home::of_a_box("appended");
    assert_eq!(home.activity(), of_a_box((2245, 16), (31554, 44)));

    // msg_B again, which is counted already, msg_D, and half of msg_E's line.
    let appended = fs::read_to_string(Path::new(FIXTURES).join("claude-session-appended.jsonl")).unwrap();
    let msg_e = r#"{"type":"assistant","message":{"id":"msg_E","role":"assistant","content":[],"usage":{"input_tokens":5,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":1}}}"#;
    let (first_half, second_half) = msg_e.split_at(40);
    home.append(CLAUDE_SESSION, &format!("{appended}{first_half}"));
    home.append(
        CODEX_ROLLOUT,
        &fs::read_to_string(Path::new(FIXTURES).join("codex-rollout-appended.jsonl")).unwrap(),
    );
    assert_eq!(home.activity(), of_a_box((2245 + 2001, 16 + 9), (40000, 60)));

    home.append(CLAUDE_SESSION, &format!("{second_half}\n"));
    assert_eq!(home.activity(), of_a_box((2245 + 2001 + 5, 16 + 9 + 1), (40000, 60)));
    assert_eq!(home.activity(), of_a_box((2245 + 2001 + 5, 16 + 9 + 1), (40000, 60)));
}

#[test]
fn a_transcript_written_anew_is_read_from_its_start() {
    let home = Home::of_a_box("rewritten");
    home.activity();

    fs::remove_file(home.0.join(CODEX_ROLLOUT)).unwrap();
    fs::write(
        home.0.join(CODEX_ROLLOUT),
        fs::read_to_string(Path::new(FIXTURES).join("codex-rollout-appended.jsonl")).unwrap(),
    )
    .unwrap();
    assert_eq!(home.activity(), of_a_box((2245, 16), (40000, 60)));
}

#[test]
fn a_corrupt_cache_is_rebuilt() {
    let home = Home::of_a_box("corrupt-cache");
    fs::write(
        home.file(".cache/kitchen/activity.json"),
        "{\"version\": 1, \"claude\": [",
    )
    .unwrap();
    assert_eq!(home.activity(), of_a_box((2245, 16), (31554, 44)));
    assert_eq!(home.activity(), of_a_box((2245, 16), (31554, 44)));
}

#[test]
fn a_box_without_any_source_reports_zeros() {
    let home = Home::empty("nothing");
    assert_eq!(
        home.activity(),
        json!({
            "agents": {},
            "tool_calls": 0,
            "tool_errors": 0,
            "prompts": 0,
            "last_prompt": null,
            "last_tool": null,
        })
    );
}
