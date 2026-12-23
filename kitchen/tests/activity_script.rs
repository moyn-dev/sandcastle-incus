//! `src/actions/activity.py`, the script the sampler sends to a Box, run with the real
//! `python3` against a home directory built from `tests/fixtures/activity/`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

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
        "last_prompt": {"at": "2026-12-16T19:00:00.000Z", "text": "Fix   the failing test"},
        "last_tool": {
            "at": "2026-12-16T19:00:11.000Z",
            "kind": "command_execution",
            "text": "cd /work &&\n  cargo   clippy --all-targets -- -D warnings",
            "failed": true,
        },
        "threads": {
            "thr-a": {"title": "Fix the build", "agent": "claudeAgent", "tool_calls": 3, "tool_errors": 1, "prompts": 1, "last_at": "2026-12-16T19:00:04.000Z",
                "last_tool": {"at": "2026-12-16T19:00:04.000Z", "name": "Read", "text": "Read /work/missing.rs", "failed": true}},
            "thr-b": {"title": "Review the diff", "agent": "codex", "tool_calls": 1, "tool_errors": 0, "prompts": 0, "last_at": "2026-12-16T19:00:10.000Z",
                "last_tool": {"at": "2026-12-16T19:00:05.000Z", "name": "subagent", "text": "Review the diff", "failed": false}},
            "thr-gone": {"title": "", "agent": null, "tool_calls": 1, "tool_errors": 1, "prompts": 0, "last_at": "2026-12-16T19:00:12.000Z",
                "last_tool": {"at": "2026-12-16T19:00:11.000Z", "name": "command_execution", "text": "cd /work &&\n  cargo   clippy --all-targets -- -D warnings", "failed": true}},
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
/// the text the Box-level last tool shows, which the Kitchen redacts before it stores it.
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

// --- signals: what a session does now ---------------------------------------------------------

/// Seconds before now, as the agents write a time.
fn ago(seconds: i64) -> String {
    static STARTED: LazyLock<i64> = LazyLock::new(|| laravel::time::Timestamp::now().as_second());
    let at = *STARTED - seconds;
    format!("{:.3}", laravel::time::Timestamp::from_second(at).unwrap())
}

fn jsonl(records: &[Value]) -> String {
    records.iter().map(|record| format!("{record}\n")).collect()
}

fn prompt(at: i64, text: &str) -> Value {
    json!({"type": "user", "timestamp": ago(at), "permissionMode": "plan", "message": {"role": "user", "content": text}})
}

/// A model call that uses `tool`, with 1000 tokens read from the cache and `grown` written to it.
fn calls(at: i64, id: &str, tool: &str, input: Value, written: i64) -> Value {
    json!({"type": "assistant", "timestamp": ago(at), "effort": "high", "message": {
        "id": format!("msg-{id}"), "model": "claude-opus-5-5", "role": "assistant", "stop_reason": "tool_use",
        "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}],
        "usage": {"input_tokens": 1, "cache_read_input_tokens": 1000, "output_tokens": 10, "cache_creation_input_tokens": written,
            "cache_creation": {"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": written}}}})
}

fn result(at: i64, id: &str, error: Option<&str>) -> Value {
    json!({"type": "user", "timestamp": ago(at), "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": id, "is_error": error.is_some(), "content": error.unwrap_or("ok")}]}})
}

fn says(at: i64, id: &str) -> Value {
    json!({"type": "assistant", "timestamp": ago(at), "message": {"id": id, "model": "claude-opus-5-5", "role": "assistant",
        "stop_reason": "end_turn", "content": [{"type": "text", "text": "Done."}], "usage": {"input_tokens": 1, "output_tokens": 1}}})
}

fn bash(command: &str) -> Value {
    json!({ "command": command, "description": "Runs it" })
}

impl Home {
    fn write(&self, relative: &str, records: &[Value]) {
        fs::write(self.file(relative), jsonl(records)).unwrap();
    }

    fn records(&self, relative: &str, records: &[Value]) {
        self.append(relative, &jsonl(records));
    }

    /// Runs `sql` on the Box's T3 database after the columns and tables the signals need.
    fn t3(&self, sql: &str) {
        let path = self.file(".t3/userdata/statev2.sqlite");
        let status = Command::new("python3")
            .args(["-c", "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2]); c.commit()"])
            .arg(path)
            .arg(format!(
                "CREATE TABLE orchestration_v2_projection_threads (thread_id TEXT, title TEXT, default_provider TEXT,
                   runtime_mode TEXT, interaction_mode TEXT, active_provider_thread_id TEXT, payload_json TEXT);
                 CREATE TABLE orchestration_v2_projection_provider_threads (provider_thread_id TEXT, thread_id TEXT, updated_at TEXT, payload_json TEXT);
                 CREATE TABLE orchestration_v2_projection_runs (run_id TEXT, thread_id TEXT, status TEXT);
                 CREATE TABLE orchestration_v2_projection_subagents (subagent_id TEXT, thread_id TEXT, status TEXT);
                 CREATE TABLE orchestration_v2_projection_turn_items (turn_item_id TEXT, thread_id TEXT, type TEXT, status TEXT, updated_at TEXT, payload_json TEXT);
                 {sql}"
            ))
            .status()
            .unwrap();
        assert!(status.success());
    }
}

const LIVE: &str = ".claude/projects/-work/live.jsonl";

fn signals(report: &Value, thread: &str) -> Value {
    let signals = &report["threads"][thread]["signals"];
    assert!(signals.is_object(), "{thread} has signals: {report}");
    signals.clone()
}

#[test]
fn a_session_run_directly_is_a_thread_with_what_it_does_now() {
    let home = Home::empty("direct");
    home.write(
        LIVE,
        &[
            prompt(300, "Fix the\nflaky test"),
            calls(
                290,
                "e1",
                "Edit",
                json!({"file_path": "/work/a.rs", "old_string": "a", "new_string": "b"}),
                5000,
            ),
            result(289, "e1", None),
            calls(
                280,
                "c1",
                "Bash",
                bash("git add -A && git commit -m 'git push later'"),
                100,
            ),
            result(279, "c1", None),
            calls(270, "p1", "Bash", bash("git push -u origin fix"), 100),
            result(269, "p1", None),
            calls(200, "t1", "Bash", bash("cd kitchen && cargo test terminal"), 300),
        ],
    );

    let report = home.activity();
    let thread = &report["threads"]["live"];
    assert_eq!(thread["direct"], true);
    assert_eq!(thread["title"], "Fix the");
    assert_eq!(thread["agent"], "claude");
    assert_eq!(thread["tool_calls"], 4);
    assert_eq!(thread["prompts"], 1);
    assert_eq!(thread["last_tool"]["text"], "cd kitchen && cargo test terminal");
    let now = signals(&report, "live");
    assert_eq!(now["working"], true);
    assert_eq!(now["running"]["at"], ago(200));
    assert_eq!(now["running"]["tool"], "Bash");
    assert_eq!(now["running"]["text"], "cd kitchen && cargo test terminal");
    assert_eq!(now["running"]["usual_seconds"], Value::Null, "it never ran here before");
    assert_eq!(now["last_record_at"], ago(200));
    assert_eq!(now["edit_at"], ago(289));
    assert_eq!(now["commit_at"], ago(279));
    assert_eq!(now["push_at"], ago(269));
    assert_eq!(now["test_at"], Value::Null, "the first test run has not ended");
    assert_eq!(now["context_tokens"], 1301);
    assert_eq!(now["context_window"], Value::Null, "Claude Code records none");
    assert_eq!(now["model"], "claude-opus-5-5");
    assert_eq!(now["effort"], "high");
    assert_eq!(now["permission_mode"], "plan");
    assert_eq!(now["plan_mode"], true);
    // Two calls after the commit: [input, cache read, 5 minutes, 1 hour, output].
    assert_eq!(now["spent"], json!({"claude-opus-5-5": [2, 2000, 0, 400, 20]}));
    assert_eq!(now["last_hour"], json!({"claude-opus-5-5": [4, 4000, 0, 5500, 40]}));
    assert_eq!(report["tool_calls"], 0, "T3's counters stay T3's");
}

#[test]
fn an_incremental_run_says_what_one_run_over_the_whole_file_says() {
    let records = [
        prompt(900, "Go"),
        calls(890, "t1", "Bash", bash("cargo test"), 10),
        result(880, "t1", Some("Exit code 101\ntest a failed in 0.51s")),
        calls(870, "c1", "Bash", bash("git commit -am one"), 10),
        result(869, "c1", None),
        calls(860, "t2", "Bash", bash("cargo test"), 10),
        result(840, "t2", Some("Exit code 101\ntest a failed in 0.72s")),
        calls(830, "e1", "Edit", json!({"file_path": "/a"}), 10),
        result(829, "e1", None),
        calls(820, "t3", "Bash", bash("cargo test"), 10),
        result(800, "t3", Some("Exit code 101\ntest a failed in 0.44s")),
        says(790, "msg-end"),
    ];
    let whole = Home::empty("whole");
    whole.write(LIVE, &records);
    let steps = Home::empty("steps");
    steps.write(LIVE, &records[..1]);
    steps.activity();
    for record in &records[1..] {
        steps.records(LIVE, std::slice::from_ref(record));
        steps.activity();
    }

    let (whole, steps) = (whole.activity(), steps.activity());
    assert_eq!(whole["threads"], steps["threads"]);
    assert_eq!(whole["models"], steps["models"]);
    let now = signals(&steps, "live");
    assert_eq!(now["working"], false, "the agent ended its turn");
    assert_eq!(
        now["failures"]["count"], 2,
        "the failure before the commit is not in the run"
    );
}

#[test]
fn the_same_call_failing_the_same_way_is_one_run_and_never_shows_the_error() {
    let fail = |at: i64, n: i64, error: &str| {
        let id = format!("t{n}");
        [
            calls(at, &id, "Bash", bash("cargo test terminal"), 0),
            result(at - 5, &id, Some(error)),
        ]
    };
    let home = Home::empty("loop");
    home.write(LIVE, &[prompt(1000, "Go")]);
    home.records(LIVE, &fail(900, 1, "SECRET-DETAIL: got 404, finished in 1.20s"));
    home.records(LIVE, &fail(800, 2, "SECRET-DETAIL: got 404, finished in 3.40s"));
    home.records(
        LIVE,
        &[
            calls(750, "e1", "Edit", json!({"file_path": "/a"}), 0),
            result(749, "e1", None),
        ],
    );
    home.records(LIVE, &fail(700, 3, "SECRET-DETAIL: got 404, finished in 0.90s"));
    let report = home.activity();
    let run = signals(&report, "live")["failures"].clone();
    assert_eq!(run["count"], 3, "an edit between does not end it");
    assert_eq!(run["text"], "cargo test terminal");
    assert_eq!(run["since"], ago(895));
    assert_eq!(run["at"], ago(695));
    assert_eq!(run["hash"].as_str().unwrap().len(), 16);
    let cache = fs::read_to_string(home.0.join(".cache/kitchen/activity.json")).unwrap();
    for text in [report.to_string(), cache] {
        assert!(!text.contains("SECRET-DETAIL"), "{text}");
    }

    // Another error begins a new run; the call working again ends it.
    home.records(LIVE, &fail(600, 4, "got 500"));
    assert_eq!(signals(&home.activity(), "live")["failures"]["count"], 1);
    home.records(
        LIVE,
        &[
            calls(500, "ok", "Bash", bash("cargo test terminal"), 0),
            result(499, "ok", None),
        ],
    );
    let now = signals(&home.activity(), "live");
    assert_eq!(now["failures"], Value::Null);
    assert_eq!(now["test_at"], ago(499));
}

#[test]
fn a_running_call_knows_what_it_usually_takes_in_this_box() {
    let home = Home::empty("usual");
    let mut other = vec![prompt(3000, "Go")];
    for (n, seconds) in [10, 60, 20].into_iter().enumerate() {
        let id = format!("t{n}");
        let at = 2900 - 100 * n as i64;
        other.push(calls(at, &id, "Bash", bash(&format!("cargo test case_{n}")), 0));
        other.push(result(at - seconds, &id, None));
    }
    home.write(".claude/projects/-work/other.jsonl", &other);
    home.write(
        LIVE,
        &[
            prompt(100, "Go"),
            calls(90, "a", "Bash", bash("timeout 600 cargo test 2>&1 | tail"), 0),
        ],
    );

    let running = signals(&home.activity(), "live")["running"].clone();
    assert_eq!(running["usual_seconds"], 20.0, "the median of the three runs");
    assert_eq!(
        home.activity()["threads"]["live"]["signals"]["running"],
        running,
        "a second run counts none twice"
    );
}

#[test]
fn a_question_is_no_running_tool_and_an_interruption_ends_the_turn() {
    let home = Home::empty("question");
    home.write(
        LIVE,
        &[
            prompt(100, "Go"),
            calls(90, "q", "AskUserQuestion", json!({"questions": []}), 0),
        ],
    );
    let now = signals(&home.activity(), "live");
    assert_eq!((&now["asking"], &now["running"]), (&json!(true), &Value::Null));
    home.records(LIVE, &[prompt(80, "[Request interrupted by user]")]);
    let now = signals(&home.activity(), "live");
    assert_eq!((&now["asking"], &now["working"]), (&json!(false), &json!(false)));
}

#[test]
fn a_subagents_work_and_spending_are_its_sessions() {
    let home = Home::empty("subagents");
    home.write(
        LIVE,
        &[
            prompt(300, "Go"),
            calls(
                290,
                "s",
                "Agent",
                json!({"description": "Review", "prompt": "Review it"}),
                0,
            ),
        ],
    );
    home.write(
        ".claude/projects/-work/live/subagents/agent-a1.jsonl",
        &[
            prompt(289, "Review it"),
            calls(100, "e", "Write", json!({"file_path": "/work/b"}), 0),
            result(99, "e", None),
        ],
    );

    let report = home.activity();
    assert_eq!(
        report["threads"].as_object().unwrap().len(),
        1,
        "a subagent is no thread"
    );
    let now = signals(&report, "live");
    assert_eq!(now["subagents"], 1);
    assert_eq!(now["last_record_at"], ago(99));
    assert_eq!(now["edit_at"], ago(99));
    assert_eq!(now["spent"]["claude-opus-5-5"][4], 20, "both calls' output");
    assert_eq!(now["running"]["tool"], "Agent");

    // The parent's commit ends what the subagent spent before it.
    home.records(
        LIVE,
        &[
            result(60, "s", None),
            calls(50, "c", "Bash", bash("git commit -am x"), 0),
            result(49, "c", None),
        ],
    );
    let now = signals(&home.activity(), "live");
    assert_eq!(now["spent"], json!({}));
    assert_eq!(now["subagents"], 1);
}

#[test]
fn a_codex_session_reports_its_signals() {
    let at =
        |seconds: i64, kind: &str, payload: Value| json!({"timestamp": ago(seconds), "type": kind, "payload": payload});
    let count = |input: i64, cached: i64, last: i64| {
        json!({"type": "token_count", "info": {"model_context_window": 272000,
            "total_token_usage": {"input_tokens": input, "cached_input_tokens": cached, "output_tokens": 10},
            "last_token_usage": {"input_tokens": last, "cached_input_tokens": cached, "output_tokens": 10}}})
    };
    let call = |id: &str, command: &str| json!({"type": "function_call", "name": "exec_command", "call_id": id, "arguments": json!({"cmd": command}).to_string()});
    let output = |id: &str, text: &str| json!({"type": "function_call_output", "call_id": id, "output": text});
    let home = Home::empty("codex-signals");
    home.write(
        ".codex/sessions/2026/12/22/rollout-x.jsonl",
        &[
            at(500, "session_meta", json!({"id": "cx-1"})),
            at(499, "event_msg", json!({"type": "task_started", "model_context_window": 272000})),
            at(498, "turn_context", json!({"model": "gpt-5.5", "effort": "high", "sandbox_policy": {"type": "workspace-write"}, "collaboration_mode": {"mode": "plan"}})),
            at(497, "event_msg", json!({"type": "user_message", "message": "Upgrade Vite"})),
            at(490, "response_item", json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": "p", "input": "*** Begin Patch"})),
            at(489, "response_item", json!({"type": "custom_tool_call_output", "call_id": "p", "output": "{\"output\":\"ok\",\"metadata\":{\"exit_code\":0}}"})),
            at(480, "event_msg", count(5000, 1000, 5000)),
            at(470, "response_item", call("a", "npm test")),
            at(460, "response_item", output("a", "Process exited with code 1\nOutput:\nboom")),
            at(450, "response_item", call("b", "npm test")),
            at(440, "response_item", output("b", "Process exited with code 1\nOutput:\nboom")),
            at(430, "response_item", call("c", "npm run build")),
        ],
    );

    let report = home.activity();
    assert_eq!(report["threads"]["cx-1"]["title"], "Upgrade Vite");
    assert_eq!(report["threads"]["cx-1"]["agent"], "codex");
    let now = signals(&report, "cx-1");
    assert_eq!(now["running"]["text"], "npm run build");
    assert_eq!(now["failures"]["count"], 2);
    assert_eq!(now["edit_at"], ago(489));
    assert_eq!(now["test_at"], ago(440));
    assert_eq!(now["commit_at"], Value::Null);
    assert_eq!(
        (&now["context_tokens"], &now["context_window"]),
        (&json!(5000), &json!(272000))
    );
    assert_eq!(
        (&now["effort"], &now["permission_mode"], &now["plan_mode"]),
        (&json!("high"), &json!("workspace-write"), &json!(true))
    );
    assert_eq!(now["spent"], json!({"gpt-5.5": [4000, 1000, 0, 0, 10]}));

    home.records(
        ".codex/sessions/2026/12/22/rollout-x.jsonl",
        &[at(400, "event_msg", json!({"type": "task_complete"}))],
    );
    let now = signals(&home.activity(), "cx-1");
    assert_eq!((&now["working"], &now["running"]), (&json!(false), &Value::Null));
}

#[test]
fn a_session_under_a_t3_thread_is_reported_once_under_the_thread() {
    let home = Home::empty("under-t3");
    home.write(LIVE, &[prompt(60, "Go"), calls(50, "a", "Bash", bash("cargo test"), 0)]);
    home.write(".claude/projects/-work/other.jsonl", &[prompt(400, "Alone")]);
    let item = json!({"createdBy": "user", "text": "Go"});
    home.t3(&format!(
        "INSERT INTO orchestration_v2_projection_threads VALUES ('thr', 'Fix it', 'claudeAgent', 'full-access', 'default', 'pt-2',
           '{{\"modelSelection\":{{\"model\":\"claude-opus-5-5\"}}}}');
         INSERT INTO orchestration_v2_projection_provider_threads VALUES
           ('pt-1', 'thr', '{new}', '{{\"nativeThreadRef\":{{\"nativeId\":\"gone\"}}}}'),
           ('pt-2', 'thr', '{old}', '{{\"nativeThreadRef\":{{\"nativeId\":\"live\"}},\"contextUsage\":{{\"usedTokens\":7,\"maxTokens\":500000}}}}');
         INSERT INTO orchestration_v2_projection_subagents VALUES ('s1', 'thr', 'running'), ('s2', 'thr', 'completed');
         INSERT INTO orchestration_v2_projection_turn_items VALUES ('i1', 'thr', 'user_message', 'completed', '{old}', '{item}');",
        new = ago(1),
        old = ago(60),
    ));

    let report = home.activity();
    let mut ids: Vec<&String> = report["threads"].as_object().unwrap().keys().collect();
    ids.sort();
    assert_eq!(ids, ["other", "thr"], "the session is its thread, not one of its own");
    assert_eq!(report["threads"]["thr"].get("direct"), None);
    let now = signals(&report, "thr");
    assert_eq!(now["running"]["text"], "cargo test");
    assert_eq!(now["permission_mode"], "full-access", "T3's word wins");
    assert_eq!(now["plan_mode"], false);
    assert_eq!(now["context_tokens"], 1001, "the session's own count");
    assert_eq!(now["context_window"], 500_000, "T3's");
    assert_eq!(now["subagents"], 1);
    assert_eq!(
        signals(&report, "other")["context_window"],
        Value::Null,
        "its model is not known yet"
    );
}

/// agy under T3 without its own files, as every agent T3 names no readable session for.
#[test]
fn a_thread_without_a_native_session_reports_what_t3_recorded() {
    let home = Home::empty("t3-items");
    let command = |input: &str, start: i64, end: Option<i64>, output: &str| {
        json!({"input": input, "startedAt": ago(start), "completedAt": end.map(ago), "output": output}).to_string()
    };
    let mut items = String::new();
    for (n, start) in [500, 400, 300].into_iter().enumerate() {
        items += &format!(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES ('f{n}', 'thr', 'command_execution', 'failed', '{}', '{}');",
            ago(start - 10),
            command("pytest -q", start, Some(start - 10), "boom"),
        );
    }
    items += &format!(
        "INSERT INTO orchestration_v2_projection_turn_items VALUES ('e', 'thr', 'file_change', 'completed', '{}', '{{\"fileName\":\"/a\"}}');
         INSERT INTO orchestration_v2_projection_turn_items VALUES ('r', 'thr', 'command_execution', 'running', '{}', '{}');",
        ago(200),
        ago(100),
        command("pytest -q", 100, None, ""),
    );
    home.t3(&format!(
        "INSERT INTO orchestration_v2_projection_threads VALUES ('thr', 'Docs', 'antigravity', 'full-access', 'plan', NULL, '{{}}');
         INSERT INTO orchestration_v2_projection_runs VALUES ('run', 'thr', 'running');
         {items}"
    ));

    let now = signals(&home.activity(), "thr");
    assert_eq!(now["working"], true);
    assert_eq!(now["running"]["at"], ago(100));
    assert_eq!(now["running"]["usual_seconds"], 10.0);
    assert_eq!(now["failures"]["count"], 3);
    assert_eq!(now["edit_at"], ago(200));
    assert_eq!(now["test_at"], ago(290));
    assert_eq!(now["plan_mode"], true);
    for unknown in ["effort", "context_tokens", "context_window", "spent", "last_hour"] {
        assert_eq!(now[unknown], Value::Null, "{unknown} is not known, not zero");
    }
}

/// agy's own database, with its real steps brought forward to now.
#[test]
fn an_agy_conversation_run_directly_reports_what_its_database_holds() {
    let home = Home::empty("agy-signals");
    let sql = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sessions/agy.sql")).unwrap();
    let path = home.file(".gemini/antigravity-cli/conversations/conv.db");
    let status = Command::new("python3")
        .args([
            "-c",
            "import sqlite3, sys, time\n\
             c = sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2])\n\
             c.execute('CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB)')\n\
             def var(n):\n\
             \x20   out = b''\n\
             \x20   while n > 127: out += bytes([n & 127 | 128]); n >>= 7\n\
             \x20   return out + bytes([n])\n\
             old = 1766171773\n\
             import re\n\
             rows = c.execute('SELECT idx, step_payload FROM steps').fetchall()\n\
             for i, p in rows:\n\
             \x20   at = p.index(b'\\x2a'); at = p.index(b'\\x08', at); end = at + 6\n\
             \x20   c.execute('UPDATE steps SET step_payload = ? WHERE idx = ?', (p[:at + 1] + var(int(time.time()) - 100 + i) + p[end:], i))\n\
             c.commit()",
        ])
        .arg(&path)
        .arg(&sql)
        .status()
        .unwrap();
    assert!(status.success());

    let report = home.activity();
    let thread = &report["threads"]["conv"];
    assert_eq!(
        (&thread["agent"], &thread["direct"]),
        (&json!("agy"), &json!(true)),
        "{report}"
    );
    assert_eq!(thread["tool_calls"], 4);
    assert_eq!(thread["tool_errors"], 2);
    let now = signals(&report, "conv");
    assert_eq!(now["working"], false, "its last step is a reply without a call");
    assert!(now["edit_at"].is_string());
    assert!(now["context_tokens"].as_i64().unwrap() > 0);
    for unknown in ["effort", "permission_mode", "plan_mode", "context_window"] {
        assert_eq!(now[unknown], Value::Null, "{unknown}");
    }
}

#[test]
fn a_quiet_session_keeps_only_its_sums_and_is_read_again_when_it_goes_on() {
    let home = Home::empty("quiet");
    let day = 24 * 3600;
    home.write(
        LIVE,
        &[
            prompt(day + 100, "Go"),
            calls(day + 90, "a", "Bash", bash("cargo test"), 0),
        ],
    );
    let before = home.activity();
    assert_eq!(before["threads"], json!({}));
    let cache: Value =
        serde_json::from_str(&fs::read_to_string(home.0.join(".cache/kitchen/activity.json")).unwrap()).unwrap();
    let entry = cache["claude"].as_object().unwrap().values().next().unwrap();
    let mut kept: Vec<&String> = entry.as_object().unwrap().keys().collect();
    kept.sort();
    assert_eq!(kept, ["inode", "models", "offset", "size"]);
    assert_eq!(home.activity(), before);

    home.records(
        LIVE,
        &[result(20, "a", None), calls(10, "b", "Bash", bash("cargo test"), 0)],
    );
    let after = home.activity();
    assert_eq!(after["threads"]["live"]["tool_calls"], 2);
    assert_eq!(
        after["models"]["claude"]["claude-opus-5-5"]["output"], 20,
        "counted once each"
    );
}

/// Runs the script with no time to read: it gives up after the first line it reads.
fn hurried(home: &Home) {
    let script = fs::read_to_string(SCRIPT).unwrap();
    let hurried = script.replace("READ_SECONDS = 12", "READ_SECONDS = -1");
    assert_ne!(script, hurried);
    let output = Command::new("python3")
        .args(["-c", &hurried])
        .env("HOME", &home.0)
        .output()
        .unwrap();
    assert!(!output.status.success(), "a part of the numbers is no sample");
    assert!(output.stdout.is_empty());
}

#[test]
fn a_read_that_runs_out_of_time_goes_on_where_it_stopped_also_in_an_old_file() {
    let day = 24 * 3600;
    let home = Home::empty("out-of-time");
    home.write(
        LIVE,
        &[
            prompt(day + 100, "Go"),
            calls(day + 90, "a", "Bash", bash("cargo test"), 0),
            calls(day + 80, "b", "Bash", bash("cargo test"), 0),
            calls(day + 70, "c", "Bash", bash("cargo test"), 0),
        ],
    );
    let offset = || {
        let cache = fs::read_to_string(home.0.join(".cache/kitchen/activity.json")).unwrap();
        let cache: Value = serde_json::from_str(&cache).unwrap();
        cache["claude"].as_object().unwrap().values().next().unwrap()["offset"]
            .as_u64()
            .unwrap()
    };
    let mut read = 0;
    for _ in 0..3 {
        hurried(&home);
        assert!(offset() > read, "each run reads on");
        read = offset();
    }
    assert_eq!(home.activity()["models"]["claude"]["claude-opus-5-5"]["output"], 30);
}

/// A crash can leave half a line at the end of a file for good.
#[test]
fn an_old_file_that_ends_in_half_a_line_is_not_read_again_each_run() {
    let home = Home::empty("half-a-line");
    home.write(LIVE, &[calls(25 * 3600, "a", "Bash", bash("cargo test"), 0)]);
    home.append(LIVE, "{\"type\":");
    let first = home.activity();
    let cache = home.0.join(".cache/kitchen/activity.json");
    // Were the file read again, its real tokens would come back.
    let text = fs::read_to_string(&cache).unwrap();
    fs::write(&cache, text.replace("[1001,10,1000]", "[1001,77,1000]")).unwrap();
    assert_eq!(first["models"]["claude"]["claude-opus-5-5"]["output"], 10);
    assert_eq!(home.activity()["models"]["claude"]["claude-opus-5-5"]["output"], 77);
}

// --- what one odd value may cost ----------------------------------------------------------------

#[test]
fn a_lone_surrogate_leaves_text_that_serde_reads() {
    let home = Home::empty("surrogate");
    let line = |record: Value| record.to_string().replace("BROKEN", "\\ud83d");
    home.write(LIVE, &[]);
    home.append(LIVE, &format!("{}\n", line(prompt(60, "Fix BROKEN now"))));
    home.append(
        LIVE,
        &format!("{}\n", line(calls(50, "a", "Bash", bash("echo BROKEN"), 0))),
    );
    // `activity` parses the output with serde_json, as the Kitchen does.
    let report = home.activity();
    assert_eq!(report["models"]["claude"]["claude-opus-5-5"]["output"], 10);
    assert_eq!(report["threads"]["live"]["title"], "Fix \u{fffd} now");
    assert_eq!(signals(&report, "live")["running"]["text"], "echo \u{fffd}");
}

#[test]
fn an_output_nested_too_deep_costs_no_sample_and_is_not_met_twice() {
    let home = Home::empty("nested");
    let path = ".codex/sessions/2026/12/22/rollout-x.jsonl";
    let at =
        |seconds: i64, kind: &str, payload: Value| json!({"timestamp": ago(seconds), "type": kind, "payload": payload});
    home.write(
        path,
        &[
            at(60, "session_meta", json!({"id": "cx"})),
            at(50, "response_item", json!({"type": "function_call", "name": "exec_command", "call_id": "a", "arguments": "[".repeat(200_000)})),
            at(40, "response_item", json!({"type": "function_call_output", "call_id": "a", "output": "[".repeat(200_000)})),
            at(30, "event_msg", json!({"type": "token_count", "info": {"total_token_usage": {"input_tokens": 7, "output_tokens": 1}}})),
        ],
    );
    let nested = format!(
        "{{\"timestamp\":\"{}\",\"payload\":{}{}}}\n",
        ago(20),
        "[".repeat(200_000),
        "]".repeat(200_000)
    );
    home.append(path, &nested);
    let report = home.activity();
    assert_eq!(report["agents"]["codex"], json!({"input": 7, "output": 1}));
    assert_eq!(report["threads"]["cx"]["tool_calls"], 1);
    assert!(home.0.join(".cache/kitchen/activity.json").is_file());
    assert_eq!(home.activity()["agents"], report["agents"]);
}

#[test]
fn a_usage_that_is_no_number_costs_that_number_alone() {
    let home = Home::empty("no-number");
    let mut odd = calls(50, "a", "Bash", bash("ls"), 0);
    odd["message"]["usage"]["cache_creation"] =
        json!({"ephemeral_1h_input_tokens": "many", "ephemeral_5m_input_tokens": {}});
    let mut huge = calls(45, "b", "Bash", bash("ls"), 0);
    huge["message"]["usage"]["input_tokens"] = json!(1e300);
    home.write(
        LIVE,
        &[prompt(60, "Go"), odd, huge, calls(40, "c", "Bash", bash("ls"), 0)],
    );
    let report = home.activity();
    assert_eq!(
        report["agents"]["claude"],
        json!({"input": 1001 + 1000 + 1001, "output": 30})
    );
    assert_eq!(signals(&report, "live")["working"], true);
}

/// The counters from before the signals hold whatever the signals run into.
#[test]
fn signals_that_fail_leave_every_counter() {
    let home = Home::of_a_box("signals-fail");
    home.write(LIVE, &[prompt(60, "Go"), calls(50, "a", "Bash", bash("ls"), 0)]);
    let whole = home.activity();
    let script = fs::read_to_string(SCRIPT).unwrap();
    for broken in [
        "def called(",
        "def prompted(",
        "def signals_of(",
        "def families(",
        "def spend(",
        "def ended(",
        "def agy_state(",
        "class T3Sessions",
    ] {
        let fresh = Home::of_a_box("signals-fail-again");
        fresh.write(LIVE, &[prompt(60, "Go"), calls(50, "a", "Bash", bash("ls"), 0)]);
        // The definition is replaced by one that always raises.
        let name = broken
            .trim_start_matches("def ")
            .trim_start_matches("class ")
            .trim_end_matches('(');
        let hurt = script.replace(
            "\nif __name__ ==",
            &format!("\ndef broken(*args):\n    raise RuntimeError('odd')\n\n\n{name} = broken\n\nif __name__ =="),
        );
        let output = Command::new("python3")
            .args(["-c", &hurt])
            .env("HOME", &fresh.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{broken}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        for key in [
            "agents",
            "models",
            "tool_calls",
            "tool_errors",
            "prompts",
            "last_prompt",
            "last_tool",
            "tools",
            "errors",
        ] {
            assert_eq!(report[key], whole[key], "{broken} costs {key}");
        }
        for thread in ["thr-a", "thr-b", "thr-gone"] {
            assert_eq!(
                report["threads"][thread]["tool_calls"], whole["threads"][thread]["tool_calls"],
                "{broken}"
            );
        }
        assert!(fresh.0.join(".cache/kitchen/activity.json").is_file(), "{broken}");
    }
}

/// The Kitchen redacts a text before it cuts it to what it stores, so it gets more than it stores.
#[test]
fn a_text_is_sent_as_written_and_cut_far_past_what_the_kitchen_stores() {
    let home = Home::empty("long-text");
    let command = format!("curl  \\\n  -d {}", "x".repeat(5_000));
    home.write(
        LIVE,
        &[
            prompt(60, &"p".repeat(5_000)),
            calls(50, "a", "Bash", bash(&command), 0),
        ],
    );
    let report = home.activity();
    let thread = &report["threads"]["live"];
    let running = signals(&report, "live")["running"]["text"].as_str().unwrap().to_owned();
    assert!(
        running.starts_with("curl  \\\n  -d xxx"),
        "not joined into one line: {}",
        &running[..30]
    );
    for text in [
        thread["title"].as_str().unwrap(),
        thread["last_tool"]["text"].as_str().unwrap(),
        &running,
    ] {
        assert_eq!(text.chars().count(), 4_000);
    }
}

// --- the same failure, and whose it is ----------------------------------------------------------

fn failing(at: i64, id: &str) -> [Value; 2] {
    [
        calls(at, id, "Bash", bash("cargo test"), 0),
        result(at - 5, id, Some("boom")),
    ]
}

const SUBAGENT: &str = ".claude/projects/-work/live/subagents/agent-a1.jsonl";

#[test]
fn a_subagent_that_ended_leaves_no_failures_to_its_session() {
    let home = Home::empty("subagent-ended");
    home.write(
        LIVE,
        &[
            prompt(900, "Go"),
            calls(890, "s", "Agent", json!({"prompt": "Test it"}), 0),
        ],
    );
    home.write(SUBAGENT, &[prompt(880, "Test it")]);
    for (n, at) in [800, 700, 120].into_iter().enumerate() {
        home.records(SUBAGENT, &failing(at, &format!("t{n}")));
    }
    assert_eq!(
        signals(&home.activity(), "live")["failures"]["count"],
        3,
        "it loops while it runs"
    );
    home.records(SUBAGENT, &[says(100, "end")]);
    assert_eq!(signals(&home.activity(), "live")["failures"], Value::Null);
}

#[test]
fn a_commit_of_the_session_ends_the_failure_runs_of_its_subagents() {
    let home = Home::empty("subagent-commit");
    home.write(LIVE, &[prompt(900, "Go")]);
    home.write(SUBAGENT, &[prompt(880, "Test it")]);
    for (n, at) in [800, 700, 120].into_iter().enumerate() {
        home.records(SUBAGENT, &failing(at, &format!("t{n}")));
    }
    home.records(
        LIVE,
        &[
            calls(400, "c", "Bash", bash("git commit -am x"), 0),
            result(399, "c", None),
        ],
    );
    let run = signals(&home.activity(), "live")["failures"].clone();
    assert_eq!(run["count"], 1, "one failure since the commit");
    assert_eq!(run["since"], ago(115));
    home.records(
        LIVE,
        &[
            calls(60, "d", "Bash", bash("git commit -am y"), 0),
            result(59, "d", None),
        ],
    );
    assert_eq!(signals(&home.activity(), "live")["failures"], Value::Null);
}

impl Home {
    /// A rollout codex 0.174.0 wrote (against a stand-in model), brought forward to end 30 seconds ago.
    fn rollout(&self, fixture: &str) -> String {
        let text = fs::read_to_string(Path::new(FIXTURES).join(fixture)).unwrap();
        let records: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let at = |record: &Value| {
            record["timestamp"]
                .as_str()
                .unwrap()
                .parse::<laravel::time::Timestamp>()
                .unwrap()
        };
        let forward = laravel::time::Timestamp::now().as_second() - 30 - at(records.last().unwrap()).as_second();
        let moved: Vec<Value> = records
            .into_iter()
            .map(|mut record| {
                let moved = at(&record) + laravel::time::SignedDuration::from_secs(forward);
                record["timestamp"] = json!(format!("{moved:.3}"));
                record
            })
            .collect();
        let path = format!(".codex/sessions/2026/12/22/rollout-{fixture}");
        self.write(&path, &moved);
        moved[0]["payload"]["id"].as_str().unwrap().to_owned()
    }
}

#[test]
fn a_real_codex_rollout_gives_its_prompt_and_one_run_of_failures() {
    let home = Home::empty("codex-real");
    let id = home.rollout("codex-0.174-exec.jsonl");
    let report = home.activity();
    let thread = &report["threads"][&id];
    assert_eq!(
        (&thread["title"], &thread["prompts"]),
        (&json!("first prompt"), &json!(1))
    );
    assert_eq!((&thread["tool_calls"], &thread["tool_errors"]), (&json!(3), &json!(3)));
    let now = signals(&report, &id);
    assert_eq!(now["failures"]["count"], 3);
    assert_eq!(now["plan_mode"], false);
    assert_eq!(now["context_window"], 258_400);
    assert_eq!(now["working"], false);
}

/// The header codex puts before a command's output differs each time: a random chunk id, the time
/// it took, a session id, token counts.
#[test]
fn the_header_of_a_codex_output_is_no_part_of_the_error() {
    let home = Home::empty("codex-header");
    let at =
        |seconds: i64, payload: Value| json!({"timestamp": ago(seconds), "type": "response_item", "payload": payload});
    let mut records = vec![json!({"timestamp": ago(900), "type": "session_meta", "payload": {"id": "cx"}})];
    for (n, chunk) in ["19bec4", "2d0cc1", "afbde4", "00ff00", "123456", "abcdef"]
        .iter()
        .enumerate()
    {
        let n64 = n as i64;
        records.push(at(800 - 100 * n64, json!({"type": "function_call", "name": "exec_command", "call_id": chunk, "arguments": "{\"cmd\":\"make x\"}"})));
        let output = format!(
            "Warning: truncated output (original token count: {n}000)\nTotal output lines: {n}0\n\nChunk ID: {chunk}\nWall time: {n}.0060 seconds\nProcess exited with code 2\nOriginal token count: {n}7\nOutput:\nboom …{n}5 tokens truncated… end\n"
        );
        records.push(at(
            790 - 100 * n64,
            json!({"type": "function_call_output", "call_id": chunk, "output": output}),
        ));
    }
    home.write(".codex/sessions/2026/12/22/rollout-x.jsonl", &records);
    assert_eq!(signals(&home.activity(), "cx")["failures"]["count"], 6);
}

/// Codex answers a long command early, with a session to wait on; its end comes under the first call.
#[test]
fn a_codex_command_runs_until_it_ends_not_until_the_first_wait() {
    let home = Home::empty("codex-slow");
    let id = home.rollout("codex-0.174-slow.jsonl");
    let report = home.activity();
    let now = signals(&report, &id);
    assert_eq!(now["failures"]["count"], 3, "{now}");
    assert_eq!(now["failures"]["tool"], "exec_command");
    assert_eq!(now["running"], Value::Null);
    let cache: Value =
        serde_json::from_str(&fs::read_to_string(home.0.join(".cache/kitchen/activity.json")).unwrap()).unwrap();
    for seconds in cache["durations"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|runs| runs.as_array().unwrap())
    {
        assert!(
            seconds.as_f64().unwrap() > 2.5,
            "the whole command, not its first half second: {cache}"
        );
    }

    // Before its end, the command is what runs, and the wait on it is not.
    let path = ".codex/sessions/2026/12/22/rollout-codex-0.174-slow.jsonl";
    let text = fs::read_to_string(home.0.join(path)).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let last_wait = lines.iter().rposition(|line| line.contains("write_stdin")).unwrap();
    fs::remove_file(home.0.join(path)).unwrap();
    fs::write(home.0.join(path), lines[..=last_wait].join("\n") + "\n").unwrap();
    let running = signals(&home.activity(), &id)["running"].clone();
    assert_eq!(running["tool"], "exec_command");
    assert!(running["text"].as_str().unwrap().contains("sleep 3"));
}

#[test]
fn what_a_codex_command_prints_does_not_keep_it_running() {
    let home = Home::empty("codex-says-running");
    let id = home.rollout("codex-0.174-slow.jsonl");
    let path = home.0.join(".codex/sessions/2026/12/22/rollout-codex-0.174-slow.jsonl");
    let meta = fs::read_to_string(&path).unwrap().lines().next().unwrap().to_owned();
    let record = |second: u32, payload: Value| {
        json!({"timestamp": format!("2026-12-22T10:00:{second:02}Z"), "type": "response_item", "payload": payload})
            .to_string()
    };
    let call =
        json!({"type": "function_call", "name": "exec_command", "call_id": "c1", "arguments": "{\"cmd\":\"ps\"}"});
    let output = json!({"type": "function_call_output", "call_id": "c1",
        "output": "Wall time: 0.1 seconds\nProcess exited with code 0\nOutput:\nProcess running with session ID 77\n"});
    fs::write(&path, [meta, record(1, call), record(2, output)].join("\n") + "\n").unwrap();

    assert_eq!(signals(&home.activity(), &id)["running"], Value::Null);
}

#[test]
fn a_codex_fork_is_its_own_session_and_spends_its_own_tokens() {
    let home = Home::empty("codex-fork");
    let original = home.rollout("codex-0.174-exec.jsonl");
    let fork = home.rollout("codex-0.174-fork.jsonl");
    let report = home.activity();
    assert_eq!(report["threads"].as_object().unwrap().len(), 2);
    assert_eq!(report["threads"][&fork]["title"], "fork goes on");
    // 500, 600, 700 and 800 tokens; the running total it starts with is the original's.
    assert_eq!(
        signals(&report, &fork)["spent"],
        json!({"gpt-5.5": [2560, 40, 0, 0, 20]})
    );
    assert_eq!(
        signals(&report, &original)["spent"],
        json!({"gpt-5.5": [960, 40, 0, 0, 20]})
    );

    // 1000 of the original and 2600 of the fork.
    assert_eq!(
        report["models"]["codex"]["gpt-5.5"],
        json!({"input": 3600, "output": 40, "cached": 80})
    );
}

/// A codex that copies the history has the original's records after the fork's own `session_meta`.
#[test]
fn what_a_codex_fork_copied_counts_for_nothing() {
    for (fixture, title, own) in [
        ("codex-0.120-fork.jsonl", "fork goes on", [700, 10, 20]),
        ("codex-0.120-subagent.jsonl", "child works", [500, 5, 10]),
    ] {
        let home = Home::empty(fixture);
        let id = home.rollout(fixture);
        let path = home.0.join(format!(".codex/sessions/2026/12/22/rollout-{fixture}"));
        let text = fs::read_to_string(&path).unwrap();
        let counted = json!({"input": own[0], "output": own[1], "cached": own[2]});

        let whole = home.activity();
        assert_eq!(whole["models"]["codex"]["gpt-5.5"], counted, "{fixture}");
        if fixture.contains("fork") {
            assert_eq!(whole["threads"][&id]["title"], title);
            assert_eq!(whole["threads"][&id]["prompts"], 1);
            assert_eq!(whole["threads"][&id]["tool_calls"], 1);
            assert_eq!(signals(&whole, &id)["spent"], json!({"gpt-5.5": [680, 20, 0, 0, 10]}));
        }

        // Wherever a run before stopped reading, also in the middle of the copy.
        for stop in 1..text.lines().count() {
            fs::remove_file(&path).unwrap();
            let start: Vec<&str> = text.lines().take(stop).collect();
            fs::write(&path, start.join("\n") + "\n").unwrap();
            home.activity();
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            let rest: Vec<&str> = text.lines().skip(stop).collect();
            std::io::Write::write_all(&mut file, (rest.join("\n") + "\n").as_bytes()).unwrap();
            assert_eq!(
                home.activity()["models"]["codex"]["gpt-5.5"],
                counted,
                "{fixture} {stop}"
            );
        }
    }
}

// --- what starts and ends a turn ------------------------------------------------------------------

#[test]
fn a_shell_line_of_the_person_starts_no_turn() {
    let home = Home::empty("bash-input");
    home.write(LIVE, &[prompt(900, "Go"), says(890, "end")]);
    for text in [
        "<bash-input>ls</bash-input>",
        "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>",
        "<bash-stderr>x</bash-stderr>",
    ] {
        home.records(LIVE, &[prompt(800, text)]);
    }
    let report = home.activity();
    assert_eq!(report["threads"]["live"]["prompts"], 1);
    assert_eq!(signals(&report, "live")["working"], false);
}

#[test]
fn a_new_prompt_ends_the_call_a_killed_agent_left_open() {
    let home = Home::empty("resumed");
    home.write(
        LIVE,
        &[prompt(5000, "Go"), calls(4900, "a", "Bash", bash("sleep 9999"), 0)],
    );
    assert_eq!(signals(&home.activity(), "live")["running"]["text"], "sleep 9999");
    home.records(LIVE, &[prompt(20, "Go on")]);
    let now = signals(&home.activity(), "live");
    assert_eq!((&now["running"], &now["working"]), (&Value::Null, &json!(true)));
}

// --- which sessions run without T3 ----------------------------------------------------------------

fn native_row(row: &str, native: &str) -> String {
    format!(
        "INSERT INTO orchestration_v2_projection_provider_threads VALUES ('{row}', '{row}', '{}', '{native}');",
        ago(1)
    )
}

fn direct(report: &Value) -> Vec<String> {
    let mut ids: Vec<String> = report["threads"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, thread)| thread["direct"] == true)
        .map(|(id, _)| id.clone())
        .collect();
    ids.sort();
    ids
}

#[test]
fn a_malformed_row_of_t3_costs_only_itself() {
    let home = Home::empty("t3-malformed");
    for id in ["live", "torn", "alone"] {
        home.write(
            &format!(".claude/projects/-work/{id}.jsonl"),
            &[prompt(900, id), prompt(60, id)],
        );
    }
    home.t3(&format!(
        "INSERT INTO orchestration_v2_projection_threads VALUES ('a', 'A', 'claudeAgent', 'full-access', 'default', 'a', '{{broken');
         {}{}
         INSERT INTO orchestration_v2_projection_turn_items VALUES ('i1', 'a', 'user_message', 'completed', '{}', '{{\"text\":\"Go\"}}'),
           ('i2', 'a', 'user_message', 'completed', '{}', '{{broken');",
        native_row("a", r#"{"nativeThreadRef":{"nativeId":"live"}}"#),
        native_row("b", r#"{"nativeThreadRef":{"nativeId":"torn"},"#),
        ago(60),
        ago(50),
    ));
    let report = home.activity();
    assert_eq!(direct(&report), ["alone"], "{report}");
    assert_eq!(signals(&report, "a")["working"], true, "the thread keeps its session");
    assert_eq!(report["prompts"], 2);
}

#[test]
fn no_session_is_direct_while_t3s_sessions_cannot_be_read() {
    let home = Home::empty("t3-unreadable");
    home.write(LIVE, &[prompt(900, "Go"), prompt(60, "Go")]);
    home.t3("DROP TABLE orchestration_v2_projection_provider_threads;");
    assert_eq!(direct(&home.activity()), [""; 0]);

    let home = Home::empty("t3-locked");
    home.write(LIVE, &[prompt(900, "Go"), prompt(60, "Go")]);
    home.t3(&native_row("a", r#"{"nativeThreadRef":{"nativeId":"live"}}"#));
    let mut lock = Command::new("python3")
        .args(["-c", "import sqlite3, sys, time\nc = sqlite3.connect(sys.argv[1])\nc.execute('BEGIN EXCLUSIVE')\nprint('held', flush=True)\ntime.sleep(60)"])
        .arg(home.0.join(".t3/userdata/statev2.sqlite"))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut held = [0; 4];
    std::io::Read::read_exact(lock.stdout.as_mut().unwrap(), &mut held).unwrap();
    let report = home.activity();
    lock.kill().unwrap();
    lock.wait().unwrap();
    assert_eq!(direct(&report), [""; 0]);
    assert_eq!(
        report["agents"]["claude"]["input"], 0,
        "the agents' own files still count"
    );
    assert_eq!(
        direct(&home.activity()),
        [""; 0],
        "and once it can be read, T3 names it"
    );
}

/// T3 starts Claude Code with `CLAUDE_CODE_ENTRYPOINT=t3-code`, and records a session a moment after it began.
#[test]
fn a_session_t3_has_not_recorded_yet_is_not_shown_as_direct() {
    let home = Home::empty("t3-not-yet");
    let from = |at: i64, entrypoint: &str| {
        let mut record = prompt(at, "Go");
        record["entrypoint"] = json!(entrypoint);
        record
    };
    home.write(".claude/projects/-work/of-t3.jsonl", &[from(900, "t3-code")]);
    home.write(".claude/projects/-work/young.jsonl", &[prompt(30, "Go")]);
    home.write(".claude/projects/-work/typed.jsonl", &[from(900, "cli")]);
    home.t3("");
    assert_eq!(direct(&home.activity()), ["typed"]);

    let without_t3 = Home::empty("no-t3-young");
    without_t3.write(LIVE, &[prompt(30, "Go")]);
    assert_eq!(
        direct(&without_t3.activity()),
        ["live"],
        "a Box without T3 has no one else to name it"
    );
}
