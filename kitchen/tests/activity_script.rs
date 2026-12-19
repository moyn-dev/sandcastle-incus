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

type Model = (&'static str, (u64, u64, u64));

fn models(rows: &[Model]) -> Value {
    Value::Object(
        rows.iter()
            .map(|(name, (input, output, cached))| {
                (
                    name.to_string(),
                    json!({"input": input, "output": output, "cached": cached}),
                )
            })
            .collect(),
    )
}

fn agent_total(rows: &[Model]) -> Value {
    json!({"input": rows.iter().map(|r| r.1.0).sum::<u64>(), "output": rows.iter().map(|r| r.1.1).sum::<u64>()})
}

/// agy names the model in the first call only; the second call is the same model.
const AGY: [Model; 1] = [("gemini-4-neon-xhigh", (15989 + 16149, 112 + 23, 13932))];

/// What the fixture Box reports, the T3 part always the same.
fn of_a_box(claude: &[Model], codex: &[Model]) -> Value {
    json!({
        "agents": {
            "claude": agent_total(claude),
            "codex": agent_total(codex),
            "agy": agent_total(&AGY),
        },
        "models": {"claude": models(claude), "codex": models(codex), "agy": models(&AGY)},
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
        "threads": {
            "thr-a": {"title": "Fix the build", "agent": "claudeAgent", "tool_calls": 3, "tool_errors": 1, "prompts": 1, "last_at": "2026-12-16T19:00:04.000Z",
                "last_tool": {"at": "2026-12-16T19:00:04.000Z", "name": "Read", "text": "Read /work/missing.rs", "failed": true}},
            "thr-b": {"title": "Review the diff", "agent": "codex", "tool_calls": 1, "tool_errors": 0, "prompts": 0, "last_at": "2026-12-16T19:00:10.000Z",
                "last_tool": {"at": "2026-12-16T19:00:05.000Z", "name": "subagent", "text": "Review the diff", "failed": false}},
            "thr-gone": {"title": "", "agent": null, "tool_calls": 1, "tool_errors": 1, "prompts": 0, "last_at": "2026-12-16T19:00:12.000Z",
                "last_tool": {"at": "2026-12-16T19:00:11.000Z", "name": "command_execution", "text": "cd /work && cargo clippy --all-targets -- -D warnings", "failed": true}},
        },
        "tools": {
            "command_execution": {"calls": 2, "errors": 1},
            "Read": {"calls": 1, "errors": 1},
            "file_change": {"calls": 1, "errors": 0},
            "subagent": {"calls": 1, "errors": 0},
        },
        "errors": [
            {"at": "2026-12-16T19:00:11.000Z", "tool": "command_execution", "thread": "thr-gone"},
            {"at": "2026-12-16T19:00:04.000Z", "tool": "Read", "thread": "thr-a"},
        ],
    })
}

const CLAUDE: [Model; 3] = [
    ("claude-opus-5-5", (1110, 5, 1000)),
    ("claude-sonnet-5-5", (1112, 7, 1110)),
    ("unknown", (23, 4, 0)),
];
const CODEX: [Model; 1] = [("gpt-5.5", (31554, 44, 15719))];

fn claude_after_d() -> [Model; 3] {
    [
        ("claude-opus-5-5", (1110 + 2001, 5 + 9, 1000 + 2000)),
        ("claude-sonnet-5-5", (1112, 7, 1110)),
        ("unknown", (23, 4, 0)),
    ]
}

/// The appended rollout switches to another model, so only its growth belongs to it.
fn codex_after_append() -> [Model; 2] {
    [
        ("gpt-5.5", (31554, 44, 15719)),
        ("gpt-5.5-mini", (40000 - 31554, 60 - 44, 31000 - 15719)),
    ]
}

#[test]
fn a_box_that_used_every_agent_reports_each_agents_tokens_and_t3s_activity() {
    let home = Home::of_a_box("every-agent");

    // Claude: msg_A once although written twice, msg_B, and the subagent's msg_C.
    // agy: 18206 uncached and 13932 read from the cache, as agy's own summary has it.
    assert_eq!(home.activity(), of_a_box(&CLAUDE, &CODEX));
}

#[test]
fn a_second_run_counts_only_what_was_appended() {
    let home = Home::of_a_box("appended");
    assert_eq!(home.activity(), of_a_box(&CLAUDE, &CODEX));

    // msg_B again, which is counted already, msg_D, and half of msg_E's line.
    let appended = fs::read_to_string(Path::new(FIXTURES).join("claude-session-appended.jsonl")).unwrap();
    let msg_e = r#"{"type":"assistant","message":{"id":"msg_E","role":"assistant","content":[],"usage":{"input_tokens":5,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":1}}}"#;
    let (first_half, second_half) = msg_e.split_at(40);
    home.append(CLAUDE_SESSION, &format!("{appended}{first_half}"));
    home.append(
        CODEX_ROLLOUT,
        &fs::read_to_string(Path::new(FIXTURES).join("codex-rollout-appended.jsonl")).unwrap(),
    );
    assert_eq!(home.activity(), of_a_box(&claude_after_d(), &codex_after_append()));

    home.append(CLAUDE_SESSION, &format!("{second_half}\n"));
    let mut claude = claude_after_d();
    claude[2].1 = (23 + 5, 4 + 1, 0);
    assert_eq!(home.activity(), of_a_box(&claude, &codex_after_append()));
    assert_eq!(home.activity(), of_a_box(&claude, &codex_after_append()));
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
    assert_eq!(
        home.activity(),
        of_a_box(&CLAUDE, &[("gpt-5.5-mini", (40000, 60, 31000))])
    );
}

#[test]
fn a_corrupt_cache_is_rebuilt() {
    let home = Home::of_a_box("corrupt-cache");
    fs::write(
        home.file(".cache/kitchen/activity.json"),
        "{\"version\": 2, \"claude\": [",
    )
    .unwrap();
    assert_eq!(home.activity(), of_a_box(&CLAUDE, &CODEX));
    assert_eq!(home.activity(), of_a_box(&CLAUDE, &CODEX));
}

#[test]
fn a_box_without_any_source_reports_zeros() {
    let home = Home::empty("nothing");
    assert_eq!(
        home.activity(),
        json!({
            "agents": {},
            "models": {},
            "tool_calls": 0,
            "tool_errors": 0,
            "prompts": 0,
            "last_prompt": null,
            "last_tool": null,
            "threads": {},
            "tools": {},
            "errors": [],
        })
    );
}

#[test]
fn models_split_each_agent_and_sum_to_its_total() {
    let report = Home::of_a_box("models-sum").activity();
    for (agent, total) in report["agents"].as_object().unwrap() {
        for key in ["input", "output"] {
            let sum: u64 = report["models"][agent]
                .as_object()
                .unwrap()
                .values()
                .map(|m| m[key].as_u64().unwrap())
                .sum();
            assert_eq!(sum, total[key].as_u64().unwrap(), "{agent} {key}");
        }
    }
}

#[test]
fn an_old_cache_is_rebuilt_not_trusted() {
    let home = Home::of_a_box("old-cache");
    fs::write(
        home.file(".cache/kitchen/activity.json"),
        r#"{"version":1,"claude":{}}"#,
    )
    .unwrap();
    assert_eq!(home.activity(), of_a_box(&CLAUDE, &CODEX));
}

/// A thread's newest tool call is a tool's, not a later message, error or request; with its name and
/// the one line of text the Box-level last tool shows, which the Kitchen redacts before it stores it.
#[test]
fn each_thread_names_its_newest_tool_with_its_text() {
    let report = Home::of_a_box("thread-tools").activity();
    let threads = &report["threads"];
    assert_eq!(threads["thr-b"]["last_tool"]["name"], "subagent");
    assert_eq!(threads["thr-b"]["last_tool"]["text"], "Review the diff");
    assert_eq!(threads["thr-gone"]["last_tool"]["name"], "command_execution");
    assert_eq!(
        threads["thr-gone"]["last_tool"]["text"], report["last_tool"]["text"],
        "the Box's newest tool is this thread's"
    );
}

#[test]
fn errors_name_time_tool_and_thread_and_never_input() {
    let report = Home::of_a_box("errors").activity();
    assert!(!report.to_string().contains("ghp_"), "{report}");
    assert_eq!(report["errors"].as_array().unwrap().len(), 2);
}
