//! What the insight says of a session's test runs, outcomes, time and loops, from the records the
//! agents write (`docs/session-insights.md`). A wrong "passed", "failed" or "not run" is worse
//! than an unknown one, so most cases here are about what a record does not settle.

use app::actions::agent_sessions::insights::{self, Facts};
use app::actions::agent_sessions::metrics::{self, Metrics};
use app::actions::agent_sessions::{claude, codex};
use app::models::Tested::{self, Failed, NotRun, Passed, Ran};
use serde_json::{Value, json};

/// A Claude Code session, one record a second unless it is told to wait.
#[derive(Default)]
struct Session {
    lines: Vec<String>,
    second: i64,
    calls: usize,
    /// Where the next records are made, when not in `/w`.
    cwd: Option<String>,
}

impl Session {
    fn wait(mut self, seconds: i64) -> Self {
        self.second += seconds;
        self
    }

    fn record(mut self, mut record: Value) -> Self {
        let at = format!(
            "2026-12-21T{:02}:{:02}:{:02}Z",
            9 + self.second / 3600,
            self.second / 60 % 60,
            self.second % 60
        );
        record["timestamp"] = json!(at);
        record["cwd"] = json!(self.cwd.as_deref().unwrap_or("/w"));
        self.lines.push(record.to_string());
        self.second += 1;
        self
    }

    fn prompt(self, text: &str) -> Self {
        self.record(json!({"type": "user", "message": {"content": text}}))
    }

    fn says(self, stop: &str) -> Self {
        let id = format!("m{}", self.lines.len());
        self.record(json!({"type": "assistant", "message": {"id": id, "stop_reason": stop,
            "content": [{"type": "text", "text": "So."}]}}))
    }

    fn calls(mut self, name: &str, input: Value) -> Self {
        self.calls += 1;
        let call = format!("t{}", self.calls);
        let id = format!("m{}", self.lines.len());
        self.record(
            json!({"type": "assistant", "message": {"id": id, "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": call, "name": name, "input": input}]}}),
        )
    }

    /// The end of the newest call.
    fn gives(self, failed: bool, text: &str) -> Self {
        let call = format!("t{}", self.calls);
        self.record(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": call, "is_error": failed, "content": text}]}}))
    }

    fn edit(self) -> Self {
        self.calls(
            "Edit",
            json!({"file_path": "/w/a.rs", "old_string": "a", "new_string": "b"}),
        )
        .gives(false, "The file was updated.")
    }

    fn bash(self, command: &str, failed: bool, text: &str) -> Self {
        self.calls("Bash", json!({"command": command})).gives(failed, text)
    }

    /// The background command of the newest call ended.
    fn notified(self, summary: &str) -> Self {
        let status = if summary.contains("completed") {
            "completed"
        } else {
            "failed"
        };
        let text = format!(
            "<task-notification>\n<task-id>b1</task-id>\n<tool-use-id>t{}</tool-use-id>\n<status>{status}</status>\n\
             <summary>Background command \"x\" {summary}</summary>\n</task-notification>",
            self.calls
        );
        self.record(json!({"type": "attachment", "attachment": {"type": "queued_command", "prompt": text}}))
    }

    fn read(self) -> (Metrics, Facts) {
        let parsed = claude::parse(".claude/projects/-w/s.jsonl", self.lines).expect("a session");
        let metrics = metrics::of(&parsed.events);
        let (facts, _) = insights::of(&parsed, &metrics);

        (metrics, facts)
    }

    fn tested(self) -> Option<Tested> {
        self.read().1.tested
    }
}

fn session() -> Session {
    Session::default().prompt("Go")
}

const STARTED: &str = "Command running in background with ID: b1. Output is being written to: /tmp/tasks/b1.output. You will be notified when it completes.";
const CARGO_OK: &str = "test a ... ok\n\ntest result: ok. 3 passed; 0 failed; 0 ignored";
const CARGO_FAILED: &str =
    "test result: FAILED. 2 passed; 1 failed; 0 ignored\n\nerror: test failed, to rerun pass `--lib`";

/// Each runner's own word that its tests passed.
const ALL_OK: &str = "test result: ok. 3 passed; 0 failed\nok  \tx/a\t0.1s\n Test Files  4 passed (4)\n  Tests:  4 passed (9 assertions)\nℹ pass 3\nℹ fail 0\n==== 5 passed in 0.12s ====";

/// What `command` after an edit makes of the session, when the call ends well with `text`.
fn after(command: &str, text: &str) -> Option<Tested> {
    session().edit().bash(command, false, text).tested()
}

#[test]
fn only_an_edit_a_test_could_cover_asks_for_one() {
    let edits = |session: Session, file: &str| {
        session
            .calls("Write", json!({"file_path": file, "content": "x"}))
            .gives(false, "The file was updated.")
    };
    let passed = || session().edit().bash("cargo test", false, CARGO_OK);

    for file in [
        "/w/README.md",
        "/w/docs/a.mdx",
        "/w/notes.txt",
        "/w/LICENSE",
        "/w/CHANGELOG",
        "/tmp/scratch.py",
        "/home/lena/.claude/plans/plan.md",
        "/home/lena/.claude/x.json",
    ] {
        assert_eq!(edits(session(), file).tested(), None, "{file}");
        assert_eq!(edits(passed(), file).tested(), Some(Passed), "{file}");
    }
    for file in [
        "/w/src/a.rs",
        "src/a.rs",
        "/w/Makefile",
        "/w/requirements.txt",
        "/w/CMakeLists.txt",
        "/w/tests/fixtures/a.txt",
        "/w/LICENSE.rs",
    ] {
        assert_eq!(edits(passed(), file).tested(), Some(NotRun), "{file}");
    }
    assert_eq!(edits(session(), "/other/src/a.rs").tested(), None);
    assert_eq!(
        edits(passed(), "/other/src/a.rs").tested(),
        None,
        "the run may not have covered it"
    );
    let unnamed = session().calls("Edit", json!({})).gives(false, "ok");
    assert_eq!(unnamed.tested(), Some(NotRun), "an edit without a name counts as code");

    let patch = |files: &[&str]| {
        let lines: String = files
            .iter()
            .map(|file| format!("*** Update File: {file}\n@@\n-a\n+b\n"))
            .collect();
        let (_, facts) = rollout(&[
            ("00:00", "session_meta", json!({"id": "c", "cwd": "/w"})),
            (
                "00:01",
                "response_item",
                json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": "c1",
                "input": format!("*** Begin Patch\n{lines}*** End Patch")}),
            ),
            (
                "00:02",
                "response_item",
                json!({"type": "custom_tool_call_output", "call_id": "c1", "output": "Exit code: 0\nOutput:\nSuccess."}),
            ),
        ]);
        facts.tested
    };
    assert_eq!(patch(&["README.md"]), None);
    assert_eq!(patch(&["README.md", "src/a.rs"]), Some(NotRun));
}

#[test]
fn an_exit_code_of_another_command_proves_nothing_of_a_test() {
    let background = |command: &str| {
        session()
            .edit()
            .bash(command, false, STARTED)
            .notified("completed (exit code 0)")
    };
    let masked = || background("cargo test 2>&1 | tail -40");

    assert_eq!(masked().tested(), Some(Ran));
    assert_eq!(background("cargo test").tested(), Some(Ran), "no word of a test");
    assert_eq!(
        background("cargo test")
            .bash("cat /tmp/tasks/b1.output", false, CARGO_OK)
            .tested(),
        Some(Passed)
    );
    assert_eq!(
        masked()
            .bash("tail -5 /tmp/tasks/b1.output", false, CARGO_FAILED)
            .tested(),
        Some(Failed)
    );
    assert_eq!(
        masked().bash("cat /tmp/tasks/b1.output", false, CARGO_OK).tested(),
        Some(Passed)
    );
    assert_eq!(
        masked()
            .calls("Read", json!({"file_path": "/tmp/tasks/b1.output"}))
            .gives(false, "1\ttest result: FAILED. 2 passed; 1 failed; 0 ignored")
            .tested(),
        Some(Failed)
    );
    assert_eq!(
        session()
            .edit()
            .bash("cargo test 2>&1 | tail -40", false, STARTED)
            .bash("cat /tmp/tasks/b1.output", false, CARGO_OK)
            .tested(),
        Some(Ran),
        "read while it still ran"
    );
    for command in ["cargo test | tail", "cargo test; echo done", "cargo test &"] {
        assert_eq!(after(command, "done"), Some(Ran), "{command}");
    }
    for command in [
        "set -o pipefail; cargo test 2>&1 | tail -3",
        "set -e\ncargo test\necho done",
        "cargo test && git commit -m x",
    ] {
        assert_eq!(after(command, "done"), Some(Ran), "{command}");
    }
    for command in ["cd k && cargo test", "cargo fmt && cargo test", "timeout 9 cargo test"] {
        assert_eq!(after(command, CARGO_OK), Some(Passed), "{command}");
        assert_ne!(after(command, "done"), Some(Passed), "{command}: no word of a test");
    }
    assert_eq!(after("cargo test 2>&1 | tail -3", CARGO_OK), Some(Passed));
    assert_eq!(
        after("cargo test 2>&1 | tee /tmp/l | tail -n 3", CARGO_OK),
        Some(Passed)
    );
    for command in [
        "exit 0 && cargo test",
        "exit 0; cargo test",
        "cargo test $ARGS",
        "cargo test || true",
    ] {
        assert_eq!(after(command, "done"), None, "{command}");
    }
    assert_eq!(
        after("cargo test > /tmp/l 2>&1; tail -3 /tmp/l", CARGO_FAILED),
        Some(Failed)
    );
    for (command, text) in [
        ("cargo test 2>&1 | head -30", CARGO_OK),
        ("cargo test 2>&1 | tail -n +3", CARGO_OK),
        ("cargo test 2>&1 | grep 'result: ok'", CARGO_OK),
        ("cargo test 2>/dev/null | tail -3", CARGO_OK),
    ] {
        assert_eq!(after(command, text), Some(Ran), "{command}");
    }
    for (command, text) in [
        ("cat old.log && cargo test | tail -3", CARGO_OK),
        (
            "cargo test nothing",
            "running 0 tests\n\ntest result: ok. 0 passed; 0 failed",
        ),
    ] {
        assert_eq!(after(command, text), None, "{command}");
    }
    let logged = |text: &str, shows: &str| {
        session()
            .edit()
            .bash("cargo test > /tmp/l 2>&1", true, "Exit code 101")
            .bash(shows, false, text)
            .tested()
    };
    assert_eq!(logged(CARGO_FAILED, "tail -20 /tmp/l"), Some(Failed));
    assert_eq!(
        logged(CARGO_OK, "tail -20 /tmp/l"),
        Some(Ran),
        "the exit code was not 0"
    );
    assert_eq!(logged(CARGO_FAILED, "tail -20 /tmp/other"), Some(Ran));
}

#[test]
fn a_failing_line_is_a_failed_test_only_when_the_test_failed_it() {
    let fails = |command: &str, text: &str| session().edit().bash(command, true, text).tested();

    assert_eq!(
        fails("cargo test", "Exit code 101\nno"),
        Some(Ran),
        "no sign that a test failed"
    );
    assert_eq!(
        fails("cargo test", "Exit code 101\nrunning 3 tests\nmemory allocation failed"),
        Some(Failed)
    );
    assert_eq!(
        fails("npm test", &format!("Exit code 1\n{CARGO_OK}\nerror: lint")),
        Some(Failed),
        "the script failed, and it ran tests"
    );
    assert_eq!(
        fails("cargo fmt --check && cargo test", "Exit code 1\nDiff in a.rs"),
        None
    );
    assert_eq!(
        fails(
            "cargo fmt --check && cargo test",
            &format!("Exit code 101\n{CARGO_FAILED}")
        ),
        Some(Failed)
    );
    assert_eq!(
        fails("cargo test && git push", &format!("Exit code 1\n{CARGO_OK}\nrejected")),
        Some(Ran)
    );
    assert_eq!(fails("cargo test", "Command timed out after 2m"), Some(Ran));
    assert_eq!(
        fails("cargo test", "Exit code 127\nbash: line 1: cargo: command not found"),
        None
    );
    assert_eq!(
        fails(
            "cargo test",
            "The user doesn't want to proceed with this tool use. The tool use was rejected."
        ),
        Some(NotRun)
    );
}

#[test]
fn not_run_needs_every_command_to_be_known_and_to_name_no_test() {
    for command in [
        "git add -A && git commit -m 'fix: it'",
        "git commit -m \"$(cat <<'EOF'\nIt's fixed (see below)\nEOF\n)\"",
        "cat > notes.md <<EOF\nhello\nEOF",
        "echo done # ; as it was",
        "cargo build 2>&1 | tail -5; git status",
        "ls src | head -3",
    ] {
        assert_eq!(after(command, "ok"), Some(NotRun), "{command}");
    }
    // Each may be harmless, and nothing says so for sure.
    for command in [
        "git commit -F - <<'EOF'\nfix: it\n\ncargo test\nEOF",
        "git commit -m 'fix (cargo test passes)'",
        "grep -rn 'cargo test' docs",
        "cargo test --no-run",
        "make checkout",
        "npm run build",
        "./deploy.sh",
        "echo $(date)",
        "find . -name a.sh -exec {} +",
        "git diff --quiet || git add .",
    ] {
        assert_eq!(after(command, "ok"), None, "{command}");
    }
    assert_eq!(after("cat log", CARGO_OK), None, "a summary out of nowhere");
    let delegated = session()
        .edit()
        .calls("Agent", json!({"prompt": "Look"}))
        .gives(false, "ok");
    assert_eq!(delegated.tested(), None, "a subagent may have run them");

    // After a test run, only what may be another one takes the answer away.
    let then = |command: &str| {
        session()
            .edit()
            .bash("cargo test", false, CARGO_OK)
            .bash(command, false, "ok")
            .tested()
    };
    for command in [
        "git commit -m \"$(cat <<'EOF'\nfix: it\n\ncargo test passes\nEOF\n)\" && git push",
        "for f in tests/*; do cat $f; done",
        "cargo fmt --check",
        "npm run build",
    ] {
        assert_eq!(then(command), Some(Passed), "{command}");
    }
    for command in [
        "ssh host cargo test",
        "cargo test | grep ok",
        "$RUN test",
        "./x.py test",
    ] {
        assert_eq!(then(command), Some(Ran), "{command}: one of them certainly ran");
    }
}

#[test]
fn a_test_run_is_seen_behind_what_stands_around_it() {
    for command in [
        "cargo test --no-run && cargo test",
        "npm list --version; npm test",
        "mise exec -- cargo test",
        "make -C kitchen test",
        "./scripts/test.sh",
        "bash scripts/run-tests.sh",
        "node --test",
        "uv run --frozen pytest",
        "npx --yes vitest run",
        "docker compose exec app php artisan test",
        "FOO=1 timeout 60 go test ./...",
        "bash -lc 'cd x && npm run types:check'",
        "sudo -u lena env A=b npm run test:unit -- --bail",
        "python3 -m pytest -q",
        "source .venv/bin/activate && pytest",
        "cd kitchen && mise run kitchen:test",
    ] {
        assert_eq!(after(command, ALL_OK), Some(Passed), "{command}");
    }
    for command in [
        "(cd kitchen && cargo test)",
        "bash <<'E'\nset -e\ncargo test\nE",
        "ssh host cargo test",
        "$RUN test",
        "./x.py test",
        "PYTEST_ADDOPTS=--collect-only pytest",
        "npm run test:watch",
        "bash /tmp/test.sh",
    ] {
        assert_eq!(after(command, "done"), None, "{command}");
    }
    let conditional = "if cargo test; then echo yes; fi";
    assert_eq!(after(conditional, CARGO_FAILED), None, "a condition is not interpreted");
}

#[test]
fn a_failure_is_read_from_the_runners_own_summary() {
    let passing = "test after 2 failed attempts it stops ... ok\n1 failed attempt is logged\n\ntest result: ok. 1 passed; 0 failed";
    assert_eq!(after("cargo test", passing), Some(Passed));
    assert_eq!(after("cargo test | tail -5", passing), Some(Passed));
    for (command, text) in [
        (
            "npx tsc --noEmit | tail",
            "src/a.ts(1,2): error TS2322: Type 'a' is not assignable",
        ),
        ("bundle exec rspec | tail", "12 examples, 1 failure"),
        (
            "vendor/bin/phpunit | tail",
            "FAILURES!\nTests: 5, Assertions: 9, Failures: 1.",
        ),
        ("node --test | tail", "# pass 3\n# fail 2"),
        (
            "npx jest 2>&1 | tail",
            "Test Suites: 1 failed, 2 passed, 3 total\nTests:       1 failed, 9 passed, 10 total",
        ),
        (
            "npx vitest run | tail",
            " Test Files  1 failed | 3 passed (4)\n      Tests  1 failed | 9 passed (10)",
        ),
        ("pytest | tail -1", "==== 1 failed, 9 passed in 0.12s ===="),
        ("go test ./... | tail", "--- FAIL: TestA (0.00s)\nFAIL"),
    ] {
        assert_eq!(after(command, text), Some(Failed), "{command}");
    }
    for (command, text) in [
        ("bundle exec rspec | tail", "12 examples, 0 failures"),
        ("node --test | tail", "# pass 3\n# fail 0"),
        (
            "npx vitest run | tail",
            " Test Files  4 passed (4)\n      Tests  9 passed (9)",
        ),
        ("pytest | tail -1", "9 passed in 0.12s"),
    ] {
        assert_eq!(after(command, text), Some(Passed), "{command}");
    }
    assert_eq!(
        after("cargo test | tail -5", "# fail 2"),
        Some(Ran),
        "another runner's summary says nothing of cargo"
    );
    assert_eq!(after("npx tsc --noEmit | head", ""), Some(Ran));
}

#[test]
fn a_merge_that_is_only_armed_is_no_merge() {
    let merged = |session: Session| session.read().0.pull_merged;
    let tool = |name: &str, input: Value| merged(session().calls(name, input).gives(false, "ok"));

    assert!(merged(session().bash("gh pr merge 3 --squash", false, "")));
    assert!(!merged(session().bash("gh pr merge 3 --squash --auto", false, "")));
    assert!(!merged(session().bash("gh pr merge 3 --auto=true", false, "")));
    assert!(merged(session().bash("gh pr merge 3 --auto=false", false, "")));
    let queued = "✓ Pull request o/r#3 will be added to the merge queue for main when ready";
    assert!(!merged(session().bash("gh pr merge 3 --squash", false, queued)));
    assert!(tool(
        "mcp__t3-code__pull_request_merge",
        json!({"number": 3, "auto": false})
    ));
    assert!(!tool(
        "mcp__t3-code__pull_request_merge",
        json!({"number": 3, "auto": true, "url": "https://x"})
    ));
}

#[test]
fn an_outcome_named_in_a_text_is_no_outcome() {
    let (metrics, _) = session()
        .bash(
            "cat > notes.md <<'EOF'\ngit commit -m x\ngit push\ngh pr merge 3\nEOF",
            false,
            "",
        )
        .bash("echo 'git commit; gh pr create'", false, "")
        .read();
    assert_eq!((metrics.commits, metrics.pushed_branch), (0, false));
    assert!(!metrics.pull_opened && !metrics.pull_merged);

    let (metrics, _) = session()
        .bash(
            "cd k && git -C .. -c a=b commit -qm \"it's\" && git push && gh pr create --body \"$(cat <<'E'\nx\nE\n)\"",
            false,
            "",
        )
        .read();
    assert_eq!(
        (metrics.commits, metrics.pushed_branch, metrics.pull_opened),
        (1, true, true)
    );
}

#[test]
fn edits_that_differ_are_no_loop() {
    let failing = |session: Session, old: &str| {
        session
            .calls(
                "Edit",
                json!({"file_path": "/w/a.rs", "old_string": old, "new_string": "z"}),
            )
            .gives(true, "String to replace not found in file.")
    };
    let of = |olds: [&str; 3]| olds.into_iter().fold(session(), failing).read().1.loops;

    assert_eq!(of(["a", "b", "c"]), 0);
    assert_eq!(of(["a", "a", "a"]), 1);
    let described = |session: Session, words: &str| {
        session
            .calls("Bash", json!({"command": "cargo test", "description": words}))
            .gives(true, "Exit code 1")
    };
    assert_eq!(
        ["Test", "Test again", "Once more"]
            .into_iter()
            .fold(session(), described)
            .read()
            .1
            .loops,
        1
    );
}

#[test]
fn a_call_that_never_ended_stops_at_the_next_prompt() {
    let (_, facts) = session()
        .calls("Bash", json!({"command": "sleep 999"}))
        .wait(9)
        .prompt("Go on")
        .wait(99)
        .says("end_turn")
        .read();

    assert_eq!(facts.tool_seconds, Some(10), "until the prompt");
    assert_eq!(facts.model_seconds, Some(1 + 100));
}

fn rollout(records: &[(&str, &str, Value)]) -> (Metrics, Facts) {
    let lines = records.iter().map(|(at, kind, payload)| {
        json!({"timestamp": format!("2026-12-22T19:{at}Z"), "type": kind, "payload": payload}).to_string()
    });
    let parsed = codex::parse(".codex/sessions/2026/12/22/rollout-x.jsonl", lines).expect("a session");
    let metrics = metrics::of(&parsed.events);
    let (facts, _) = insights::of(&parsed, &metrics);

    (metrics, facts)
}

/// The records of Codex 0.174.0, as it wrote them against a stand-in model.
#[test]
fn each_way_a_codex_call_fails_is_a_failure() {
    let call = |id: &str, name: &str| json!({"type": "function_call", "namespace": "mcp__github", "name": name, "arguments": "{\"title\":\"x\"}", "call_id": id});
    let item = |id: &str, tool: &str, status: &str| {
        json!({"type": "item_completed", "item": {"type": "McpToolCall", "id": id, "server": "github", "tool": tool,
            "status": status, "result": {"content": [], "isError": status == "failed"}}})
    };
    let output = |id: &str, text: &str| {
        json!({"type": "function_call_output", "call_id": id, "output": [
            {"type": "input_text", "text": "Wall time: 0.0131 seconds\nOutput:"}, {"type": "input_text", "text": text}]})
    };
    let (refused, _) = rollout(&[
        ("00:01", "response_item", call("c1", "create_pull_request")),
        ("00:02", "event_msg", item("c1", "create_pull_request", "failed")),
        ("00:03", "response_item", output("c1", "403 Resource not accessible")),
        ("00:04", "response_item", call("c2", "merge_pull_request")),
        ("00:05", "event_msg", item("c2", "merge_pull_request", "completed")),
        ("00:06", "response_item", output("c2", "merged")),
    ]);
    assert!(!refused.pull_opened);
    assert!(refused.pull_merged);
    assert_eq!(refused.tool_errors, 1);

    for (name, text) in [
        (
            "apply_patch",
            "apply_patch verification failed: Failed to find expected lines in /w/a.txt:\nnope",
        ),
        (
            "view_image",
            "unable to locate image at `/w/a.png`: No such file or directory (os error 2)",
        ),
        ("update_plan", "unsupported call: update_plan"),
        ("write_stdin", "write_stdin failed: Unknown process id 999"),
        (
            "request_user_input",
            "request_user_input is unavailable in Default mode",
        ),
    ] {
        let (failed, facts) = rollout(&[
            (
                "00:01",
                "response_item",
                json!({"type": "function_call", "name": name, "arguments": "{}", "call_id": "c1"}),
            ),
            (
                "00:02",
                "response_item",
                json!({"type": "function_call_output", "call_id": "c1", "output": text}),
            ),
        ]);
        assert_eq!(failed.tool_errors, 1, "{name}");
        assert_eq!(facts.tested, None, "a refused patch is no edit");
    }
}

#[test]
fn what_codex_is_told_before_a_prompt_is_not_the_agent_at_work() {
    let (_, facts) = rollout(&[
        ("00:00", "event_msg", json!({"type": "user_message", "message": "Go"})),
        ("00:10", "event_msg", json!({"type": "task_complete"})),
        ("05:10", "event_msg", json!({"type": "task_started"})),
        (
            "05:10",
            "response_item",
            json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Rules"}]}),
        ),
        (
            "05:11",
            "event_msg",
            json!({"type": "user_message", "message": "Go on"}),
        ),
        ("05:20", "event_msg", json!({"type": "task_complete"})),
    ]);

    assert_eq!((facts.model_seconds, facts.waiting_seconds), (Some(10 + 9), Some(301)));
}

/// The cases two reviews found, each with the answer of the rule: a line is not interpreted, so what
/// is not one of the known shapes is unknown.
#[test]
fn ordinary_commands_that_fooled_a_reader_of_shell() {
    let vitest_then_eslint = " Test Files  4 passed (4)\n      Tests  9 passed (9)\n\n/w/a.ts\n  1:1  error  no-undef";
    let timed_out = format!("Exit code 143\nCommand timed out after 2m 0s\n{CARGO_OK}");
    let cases: [(&str, bool, &str); 47] = [
        // Wrongly passed.
        ("cargo test", true, &timed_out),
        ("timeout 600 cargo test 2>&1 | tail -20", false, CARGO_OK),
        ("cargo test 2>&1 | grep 'test result'", false, CARGO_OK),
        (
            "set -euo pipefail; set +e; cargo test > l; rc=$?; set -e; echo rc=$rc",
            false,
            "rc=101",
        ),
        (
            "make test | tail",
            false,
            "test result: ok. 3 passed; 0 failed\nmake: *** [Makefile:2: test] Error 1",
        ),
        ("npm run check | tail", false, vitest_then_eslint),
        ("npm run check; cargo test", false, CARGO_OK),
        ("cargo llvm-cov report", false, "TOTAL 90%"),
        ("jest --clearCache", false, "Cleared /tmp/jest"),
        ("nox -l", false, "* tests"),
        ("pytest --fixtures", false, "cache -- .../cacheprovider.py"),
        ("just --show test", false, "test:\n    cargo test"),
        // Wrongly not run.
        ("ssh host 'cargo test'", false, "ok"),
        ("incus exec box -- bash -lc 'cargo test'", false, "ok"),
        ("kubectl exec p -- sh -c 'npm test'", false, "ok"),
        ("script -qc 'cargo test'", false, "ok"),
        ("bash -eo pipefail -c 'cargo test | tee l'", false, "ok"),
        ("npm run -w packages/a test", true, "Exit code 1\nno"),
        ("npm -w packages/a test", true, "Exit code 1\nno"),
        ("python3.12 -m pytest", false, "ok"),
        ("$PYTHON -m pytest", false, "ok"),
        ("poetry run test", false, "ok"),
        ("php -d memory_limit=-1 artisan test", false, "ok"),
        ("cargo insta test", false, "ok"),
        ("op run -- cargo test", false, "ok"),
        ("xargs pytest", false, "ok"),
        ("flock l pytest", false, "ok"),
        ("nix develop -c vitest", false, "ok"),
        // Wrongly failed.
        (
            "python3 -m pytest",
            true,
            "Exit code 1\n/usr/bin/python3: No module named pytest",
        ),
        (
            "cargo test",
            true,
            "Exit code 101\nerror: could not find `Cargo.toml` in `/w` or any parent directory",
        ),
        (
            "docker compose exec app pytest",
            true,
            "Exit code 1\nservice \"app\" is not running",
        ),
        (
            "docker exec app pytest",
            true,
            "Exit code 1\nError response from daemon: No such container: app",
        ),
        ("uv run pytest", true, "Exit code 2\nerror: Failed to spawn: `pytest`"),
        (
            "cat missing && cargo test",
            true,
            "Exit code 1\ncat: missing: No such file or directory",
        ),
        ("V=$(false) && cargo test", true, "Exit code 1"),
        // What the same reviews took for granted.
        ("cd /other && cargo test", false, CARGO_OK),
        ("cargo test --manifest-path /other/Cargo.toml", false, CARGO_OK),
        ("cargo test || true", false, CARGO_FAILED),
        ("! cargo test", false, CARGO_FAILED),
        ("(cargo test)", false, CARGO_OK),
        ("cargo test; true", false, CARGO_OK),
        ("npm test | tail -5", false, " Test Files  4 passed (4)"),
        ("cargo test --list", false, "a: test"),
        (
            "go test ./... | tail -3",
            false,
            "ok  \tx.com/a\t0.1s\nok  \tx.com/b\t0.2s\nFAIL",
        ),
        ("go test ./...", false, "?   \tx.com/a\t[no test files]"),
        ("make test", false, "make: 'test' is up to date."),
        (
            "cargo test",
            true,
            "Exit code 101\nerror: could not compile `a` (lib test) due to 1 previous error",
        ),
    ];
    // The runner certainly ran in these, and nothing proves how it ended.
    let ran = |command: &str, text: &str| match command {
        "cargo test" => text.contains("timed out"),
        "timeout 600 cargo test 2>&1 | tail -20"
        | "cargo test 2>&1 | grep 'test result'"
        | "make test | tail"
        | "npm run check | tail"
        | "npm run check; cargo test"
        | "npm run -w packages/a test"
        | "npm -w packages/a test"
        | "cargo test; true"
        | "npm test | tail -5"
        | "go test ./... | tail -3" => true,
        _ => command.starts_with("set -euo pipefail; set +e; cargo test"),
    };
    for (command, failed, text) in cases {
        assert_eq!(
            session().edit().bash(command, failed, text).tested(),
            ran(command, text).then_some(Ran),
            "{command}: {text}"
        );
    }
    assert_eq!(
        session()
            .edit()
            .bash("go test ./... > /tmp/l 2>&1 &", false, "")
            .bash("tail /tmp/l", false, "ok  \texample.com/a\t0.1s")
            .tested(),
        Some(Ran),
        "nothing says that it ended"
    );
    assert_eq!(
        after("npm run -w packages/a test", ALL_OK),
        Some(Passed),
        "npm's exit code is the script's"
    );
}

#[test]
fn an_outcome_needs_a_call_that_ended_by_itself() {
    let pushed = |session: Session| session.read().0.pushed_branch;
    let push = || session().calls("Bash", json!({"command": "git push"}));

    assert!(pushed(push().gives(false, "")));
    assert!(!pushed(push()), "no end on record");
    assert!(!pushed(push().gives(false, STARTED)), "it still runs");
    assert!(pushed(push().gives(false, STARTED).notified("completed (exit code 0)")));
    assert!(!pushed(
        push().gives(false, STARTED).notified("failed with exit code 1")
    ));
    assert!(!pushed(push().gives(true, "Exit code 143\nCommand timed out after 2m")));
    let interrupted = push().record(json!({"type": "user", "toolUseResult": {"interrupted": true},
        "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": ""}]}}));
    assert!(!pushed(interrupted));

    let shell = |id: &str, command: &str| {
        json!({"type": "function_call", "name": "exec_command", "call_id": id,
            "arguments": json!({"cmd": command}).to_string()})
    };
    let output = |id: &str, text: &str| json!({"type": "function_call_output", "call_id": id, "output": text});
    let edit = |id: &str| {
        json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": id,
            "input": "*** Begin Patch\n*** Update File: a.rs\n*** End Patch"})
    };
    for (text, expected) in [
        ("aborted by user after 3.2s", (false, Some(Ran))),
        ("Wall time: 3.2 seconds\naborted by user", (false, None)),
        (
            "Chunk ID: a\nProcess exited with code 0\nOutput:\ntest result: ok. 3 passed; 0 failed",
            (true, Some(Passed)),
        ),
        ("no word of an exit", (false, None)),
    ] {
        let (metrics, facts) = rollout(&[
            ("00:01", "response_item", edit("c1")),
            ("00:02", "response_item", output("c1", "Exit code: 0\nSuccess.")),
            ("00:03", "response_item", shell("c2", "git push")),
            ("00:04", "response_item", output("c2", text)),
            ("00:05", "response_item", shell("c3", "cargo test")),
            ("00:06", "response_item", output("c3", text)),
        ]);
        assert_eq!((metrics.pushed_branch, facts.tested), expected, "{text}");
    }
}

#[test]
fn mcp_calls_that_fail_with_other_errors_are_no_loop() {
    let calls = |errors: [&str; 3], item_first: bool| {
        let mut records = Vec::new();
        let times: Vec<String> = (0..9).map(|second| format!("00:0{second}")).collect();
        for (n, error) in errors.into_iter().enumerate() {
            let id = format!("c{n}");
            let call =
                json!({"type": "function_call", "namespace": "mcp__x", "name": "y", "arguments": "{}", "call_id": id});
            let item = json!({"type": "item_completed", "item": {"type": "McpToolCall", "id": id, "status": "failed",
                "result": {"content": [{"type": "text", "text": error}], "isError": true}}});
            let output = json!({"type": "function_call_output", "call_id": id, "output": [{"type": "input_text", "text": error}]});
            let mut ends = [("event_msg", item), ("response_item", output)];
            if !item_first {
                ends.reverse();
            }
            records.push(("response_item", call));
            records.extend(ends);
        }
        let records: Vec<(&str, &str, Value)> = records
            .into_iter()
            .zip(&times)
            .map(|((kind, payload), at)| (at.as_str(), kind, payload))
            .collect();
        rollout(&records).1.loops
    };

    for item_first in [true, false] {
        assert_eq!(
            calls(["no such repository", "bad title", "rate limited"], item_first),
            0
        );
        assert_eq!(calls(["bad title"; 3], item_first), 1);
    }
}

#[test]
fn a_runner_certainly_ran_when_nothing_before_it_could_keep_it_from_starting() {
    for command in [
        "cargo test > /tmp/l 2>&1; grep passed /tmp/l",
        "export A=b; cargo test 2>&1 | grep ok",
        "sed -n 1,5p a.rs; cargo test | wc -l",
        "echo go && mkdir -p x && cd x && cargo test; date",
        "set -e; export A=b; cargo test; date",
        "cargo test && ./deploy.sh",
        "cat a.rs\ncargo test --lib\necho $?",
    ] {
        assert_eq!(after(command, "7"), Some(Ran), "{command}");
    }
    for command in [
        "grep -q x a.rs && cargo test; date",
        "./build.sh && cargo test | grep ok",
        "set -e; ./build.sh; cargo test; date",
        "set -n; cargo test; date",
        "exec true; cargo test; date",
        "cd x 2>/dev/null && cargo test; date",
        "echo 'cargo test'; date",
        "yes | cargo test; date",
        "cargo test --no-run; date",
        "cd ../other && cargo test; date",
        "cd /other; cargo test; date",
        "cd $W; cargo test",
        "echo $(cargo test)",
    ] {
        assert_eq!(after(command, "7"), None, "{command}");
    }
    for text in [
        "bash: line 1: cd: x: No such file or directory",
        "error[E0425]: cannot find value `a`",
        "/bin/bash: -c: line 2: syntax error near unexpected token `do'",
        "error: no test target named `a`",
    ] {
        assert_eq!(after("cd x && cargo test; date", text), None, "{text}");
    }

    let call = |command: &str, text: &str| session().edit().bash(command, true, text).tested();
    let timed_out = "Exit code 143\nCommand timed out after 2m 0s";
    assert_eq!(call("cd x && cargo test", timed_out), Some(Ran));
    assert_eq!(
        call("./build.sh; cargo test", timed_out),
        None,
        "it may have been the build"
    );
    assert_eq!(call("pkill -f a; cargo test; date", "Exit code 144"), None);
    assert_eq!(
        call("cargo test", "<tool_use_error>Blocked: use the runner</tool_use_error>"),
        None,
        "the call was never carried out"
    );
    assert_eq!(call("cargo test", "Permission to use Bash has been denied."), None);
    let open = session().edit().calls("Bash", json!({"command": "cargo test"}));
    assert_eq!(open.tested(), None, "nobody may have approved it");
    let started = |command: &str| session().edit().bash(command, false, STARTED);
    assert_eq!(started("cargo test; date").tested(), Some(Ran));
    assert_eq!(started("cd x && cargo test").tested(), None, "the cd may have failed");
    assert_eq!(
        started("cd x && cargo test | tail")
            .notified("completed (exit code 0)")
            .tested(),
        Some(Ran)
    );
    assert_eq!(
        started("cd x && cargo test; date")
            .notified("completed (exit code 0)")
            .tested(),
        None
    );

    let logged = |shows: &str, text: &str| {
        session()
            .edit()
            .bash("cargo test > /tmp/l 2>&1; echo done", false, "done")
            .bash(shows, false, text)
            .tested()
    };
    assert_eq!(logged("ls", ""), Some(Ran));
    assert_eq!(logged("grep -c x /tmp/l", "error: could not compile `a`"), None);
    let (_, insight) = {
        let parsed = claude::parse(
            ".claude/projects/-w/s.jsonl",
            session().edit().bash("cargo test | wc", false, "7").lines,
        )
        .expect("a session");
        insights::of(&parsed, &metrics::of(&parsed.events))
    };
    assert!(insight.findings.is_empty(), "{:?}", insight.findings);
}

#[test]
fn the_last_command_sets_the_exit_code_and_a_summary_of_its_own_proves_a_failure() {
    for command in ["export A=b; cargo test", "export A=b; cargo test 2>&1 | tail -3"] {
        assert_eq!(after(command, CARGO_OK), Some(Passed), "{command}");
    }
    for command in [
        "npm run check; cargo test",
        "cat old.log; cargo test nothing",
        "cargo test --lib | tail && cargo test --doc",
        "cargo test --lib; cargo test --doc",
        "./x.py test; cargo test",
    ] {
        assert_ne!(
            after(command, CARGO_OK),
            Some(Passed),
            "{command}: the first may have failed"
        );
    }
    for command in [
        "set -n; cargo test",
        "exit 0; cargo test",
        "trap 'exit 0' ERR; cargo test",
    ] {
        let text = "bash: line 1: cd: x: No such file or directory\ntest result: ok. 3 passed";
        assert_eq!(after(command, text), None, "{command}");
    }
    assert_eq!(
        after("cd x; cargo test", "bash: line 1: cd: x: No such file or directory\n7"),
        None,
        "the tests of another place"
    );
    for command in [
        "export A=b; cargo test > /tmp/l 2>&1; grep -E '^error|test result' /tmp/l | head -20",
        "cargo test 2>&1 | grep -E 'FAILED|panicked'",
    ] {
        assert_eq!(after(command, CARGO_FAILED), Some(Failed), "{command}");
    }
    for command in [
        "cargo test > /tmp/l 2>&1; cat /tmp/old",
        "cargo test > /tmp/l 2>&1; git diff",
        "cat /tmp/l; cargo test > /tmp/l 2>&1; date",
        "cargo test >> /tmp/l 2>&1; tail /tmp/l",
        "cargo test --lib; cargo test --doc; date",
        "cargo test -- --nocapture | tail",
    ] {
        assert_eq!(
            after(command, CARGO_FAILED),
            Some(Ran),
            "{command}: whose summary is it?"
        );
    }
}

#[test]
fn an_edit_through_the_shell_is_a_likely_one() {
    const EDITS: [&str; 16] = [
        "sed -i 's/a/b/' src/a.rs",
        "sed -i.bak -e 's/a/b/' src/a.rs",
        "perl -pi -e 's/a/b/' src/a.rs",
        "grep -rl a src | xargs sed -i 's/a/b/'",
        "echo a > src/a.rs",
        "cat >> src/a.rs <<'E'\na\nE",
        "echo a | tee src/a.rs",
        "git apply /tmp/a.patch",
        "patch -p1 < /tmp/a.patch",
        "cp /tmp/a.rs src/a.rs",
        "mv src/a.rs /tmp/a.rs",
        "python3 - <<'E'\nopen(p, 'w').write(s)\nE",
        "python3 -c \"open('src/a.rs','w').write('x')\"",
        "python3 - <<'E'\nPath(p).write_text(s)\nE",
        "node -e 'fs.writeFileSync(p, s)'",
        "cd src && sed -i 's/a/b/' a.rs",
    ];
    const NONE: [&str; 13] = [
        "sed -n 's/a/b/p' src/a.rs",
        "echo a > /tmp/a.rs",
        "echo a > notes.md",
        "cat src/a.rs 2>/dev/null >&2",
        "cp src/a.rs /tmp/a.rs",
        "cd /tmp/x && echo a > a.rs",
        "sed -i 's/a/b/' /tmp/a.rs README.md",
        "git apply --check /tmp/a.patch",
        "python3 - <<'E'\nprint(open('src/a.rs').read())\nE",
        "python3 - <<'E'\nopen('/tmp/a.rs','w').write(s)\nE",
        "python3 - <<'E'\nsys.stdout.write(s)\nE",
        "echo a > ~/.claude/a.json",
        "date > build.log",
    ];
    let passed = |session: Session| session.bash("cargo test", false, CARGO_OK);
    for edit in EDITS {
        assert_eq!(
            session().bash(edit, false, "").tested(),
            None,
            "{edit}: it is only likely"
        );
        assert_eq!(passed(session().bash(edit, false, "")).tested(), Some(Passed), "{edit}");
        assert_eq!(passed(session().edit()).bash(edit, false, "").tested(), None, "{edit}");
        let line = format!("{edit}\ncargo test");
        let ran = session().bash(&line, false, CARGO_OK).tested();
        assert_eq!(ran, Some(Ran), "{line}: the edit may have printed it");
        let line = format!("cargo test\n{edit}");
        assert_eq!(session().edit().bash(&line, false, CARGO_OK).tested(), None, "{line}");
    }
    for none in NONE {
        assert_eq!(passed(session().bash(none, false, "")).tested(), None, "{none}");
        assert_eq!(
            passed(session().edit()).bash(none, false, "").tested(),
            Some(Passed),
            "{none}"
        );
    }
    let edited = session().edit().bash("sed -i 's/a/b/' src/a.rs", false, "");
    assert_eq!(
        edited.tested(),
        Some(NotRun),
        "the edit before it was not tested either"
    );
    for anything in [
        "python3 /tmp/fix.py",
        "bash -c \"sed -i 's/a/b/' src/a.rs; date\" x",
        "echo 'a",
        "bash <<'E'\ndate\nE",
    ] {
        assert_eq!(
            passed(session().edit()).bash(anything, false, "").tested(),
            None,
            "{anything}: it may have changed the code"
        );
        assert_eq!(passed(session().bash(anything, false, "")).tested(), None, "{anything}");
    }
    let elsewhere = "sed -i 's/a/b/' /other/a.rs";
    assert_eq!(passed(session().edit()).bash(elsewhere, false, "").tested(), None);
    let failed = passed(session().edit()).bash("sed -i 's/a/b/' src/a.rs; ls x", true, "Exit code 2");
    assert_eq!(failed.tested(), None, "the line failed after its edit, perhaps");
}

#[test]
fn a_run_without_a_test_that_passed_is_no_pass() {
    let silent = [
        ("npm test", ""),
        ("pnpm --filter web test", "(no output)"),
        ("npx tsc --noEmit", ""),
        ("make test", "all good"),
    ];
    for (command, text) in silent {
        assert_eq!(after(command, text), Some(Ran), "{command}");
    }
    for (command, text) in [
        ("node --test", "ℹ tests 0\nℹ pass 0\nℹ fail 0"),
        ("npx mocha", "\n  0 passing (1ms)\n"),
        ("bundle exec rspec", "No examples found.\n\n0 examples, 0 failures"),
        ("bin/rails test", "0 runs, 0 assertions, 0 failures, 0 errors, 0 skips"),
        ("python3 -m unittest", "Ran 0 tests in 0.000s\n\nOK"),
        ("ctest", "No tests were found!!!"),
        ("dotnet test", "No test is available in /w/bin/a.dll."),
        ("gradle test", "> Task :test NO-SOURCE\n\nBUILD SUCCESSFUL in 1s"),
        ("bats test", "1..0"),
        ("deno test", "ok | 0 passed | 0 failed (1ms)"),
        (
            "npm test",
            "> echo \"Error: no test specified\" && exit 0\nError: no test specified",
        ),
    ] {
        assert_eq!(after(command, text), None, "{command}");
    }
}

#[test]
fn a_run_counts_only_when_it_is_certainly_in_the_sessions_directory() {
    let mut moved = session().edit();
    moved.cwd = Some("/other".to_owned());
    assert_eq!(moved.bash("cargo test", false, CARGO_OK).tested(), None);
    let mut below = session().edit();
    below.cwd = Some("/w/k".to_owned());
    assert_eq!(
        below.bash("cd .. && cargo test", false, CARGO_OK).tested(),
        Some(Passed)
    );
    for command in [
        "make -C ../web test",
        "npm --prefix ../web test",
        "pytest ../other/tests",
        "cargo test --manifest-path ../o/Cargo.toml",
        "cargo test --manifest-path=/o/Cargo.toml",
        "uv run --directory ../o pytest",
        "go test -C/o ./...",
        "pytest k/../../o",
        "cd .. && cargo test",
        "cargo test --manifest-path $M",
    ] {
        assert_eq!(after(command, ALL_OK), None, "{command}");
    }
    for command in [
        "go test ./...",
        "pytest tests/a.py::test_b",
        "cargo test --manifest-path /w/k/Cargo.toml",
    ] {
        assert_eq!(after(command, ALL_OK), Some(Passed), "{command}");
    }

    let shell = |id: &str, arguments: Value| json!({"type": "function_call", "name": "exec_command", "call_id": id, "arguments": arguments.to_string()});
    let output = |id: &str, text: &str| json!({"type": "function_call_output", "call_id": id, "output": format!("Process exited with code 0\nOutput:\n{text}")});
    let codex = |edited: &str, tested: &str| {
        rollout(&[
            ("00:00", "session_meta", json!({"id": "c", "cwd": "/w"})),
            (
                "00:01",
                "response_item",
                shell("c1", json!({"cmd": "echo a > a.rs", "workdir": edited})),
            ),
            ("00:02", "response_item", output("c1", "")),
            (
                "00:03",
                "response_item",
                shell("c2", json!({"cmd": "cargo test", "workdir": tested})),
            ),
            ("00:04", "response_item", output("c2", CARGO_OK)),
        ])
        .1
        .tested
    };
    assert_eq!(codex("/w", "/w/k"), Some(Passed));
    assert_eq!(codex("k", "/w"), Some(Passed));
    assert_eq!(codex("/w", "/other"), None);
    assert_eq!(codex("/w", "../other"), None);
    assert_eq!(codex("/tmp/x", "/w"), None, "a scratch file");
    assert_eq!(codex("/other", "/w"), None, "no edit of this session's code");
}

#[test]
fn an_outcome_is_proved_by_its_own_exit_code_or_by_the_words_of_its_tool() {
    const URL: &str = "https://github.com/o/r/pull/3";
    for (command, text, expected) in [
        (
            "git add -A && git commit -m x && git push -u origin HEAD",
            "ok",
            (1, true, false, false),
        ),
        ("git status; git commit -qm x", "", (1, false, false, false)),
        (
            "git commit -m x | tail -3",
            "[main (root-commit) 1a2b3c4] x\n 1 file changed",
            (1, false, false, false),
        ),
        (
            "git commit -m x; git commit -m y; git log",
            "[x 1a2b3c4] x\n[x 2a2b3c4] y",
            (2, false, false, false),
        ),
        (
            "git push 2>&1 | tail -1",
            "   1a2b3c4..2a2b3c4  x -> x",
            (0, true, false, false),
        ),
        (
            "git push -f; git status",
            " + 1a2b3c4...2a2b3c4 HEAD -> x (forced update)",
            (0, true, false, false),
        ),
        (
            "git push -u origin x 2>&1 | tail",
            " * [new branch]      x -> x",
            (0, true, false, false),
        ),
        ("gh pr create --fill | tail -1", URL, (0, false, true, false)),
        (
            "gh pr merge 3 --squash; date",
            "✓ Squashed and merged pull request o/r#3 (x)",
            (0, false, false, true),
        ),
        ("bash -lc 'git push'", "", (0, true, false, false)),
        // git says nothing with `-q` when it worked, and why when it did not.
        (
            "git commit -qm x; git log --oneline -1",
            "1a2b3c4 x",
            (1, false, false, false),
        ),
        (
            "cd k && git add -A && git commit -q -m \"$(cat <<'E'\nx\nE\n)\"\ngit push -q; git status --short | head",
            "",
            (1, true, false, false),
        ),
        // Not proved.
        (
            "git commit -q -m x; git log -1",
            "On branch x\nnothing to commit, working tree clean",
            (0, false, false, false),
        ),
        (
            "git commit -q -m x; date",
            "eslint: 2 problems, commit hook failed",
            (0, false, false, false),
        ),
        (
            "git push -q; date",
            "To ../o\n ! [rejected]  HEAD -> m (non-fast-forward)",
            (0, false, false, false),
        ),
        ("git commit -q -m x 2>/dev/null; date", "", (0, false, false, false)),
        ("git commit -q -m x | cat; date", "", (0, false, false, false)),
        ("git commit -m x; date", "", (0, false, false, false)),
        ("cargo test && git commit -q -m x; date", "", (0, false, false, false)),
        ("make -s && git push -q; date", "", (0, false, false, false)),
        ("git commit -q -m x || true; date", "", (0, false, false, false)),
        (
            "git push 2>&1 | tail -3",
            "hint: See the 'Note about fast-forwards'",
            (0, false, false, false),
        ),
        (
            "git push 2>&1 | tail -5",
            " ! [rejected]  x -> x\n 1a2b3c4..2a2b3c4  y -> y\nerror: failed",
            (0, false, false, false),
        ),
        (
            "git fetch; git push | tail",
            "   1a2b3c4..2a2b3c4  x -> origin/x",
            (0, false, false, false),
        ),
        ("git push", "Everything up-to-date", (0, false, false, false)),
        (
            "git push || echo 'push failed'",
            "push failed",
            (0, false, false, false),
        ),
        (
            "git commit -m x 2>&1 | tail -3",
            "nothing to commit",
            (0, false, false, false),
        ),
        (
            "git commit -m x; git status",
            "nothing to commit",
            (0, false, false, false),
        ),
        (
            "git diff --cached --quiet || git commit -m x",
            "",
            (0, false, false, false),
        ),
        ("exit 0; git push", "", (0, false, false, false)),
        ("git commit -h", "usage", (0, false, false, false)),
        (
            "gh pr create --fill | tail -2",
            "a pull request already exists:\nhttps://github.com/o/r/pull/3",
            (0, false, false, false),
        ),
        (
            "gh pr merge 3 --squash || true",
            "X Pull request o/r#3 is not mergeable",
            (0, false, false, false),
        ),
        (
            "gh pr merge 3; gh pr view 3",
            "GraphQL: Base branch was modified",
            (0, false, false, false),
        ),
    ] {
        let metrics = session().bash(command, false, text).read().0;
        let got = (
            metrics.commits,
            metrics.pushed_branch,
            metrics.pull_opened,
            metrics.pull_merged,
        );
        assert_eq!(got, expected, "{command}: {text}");
    }
    let failed_later = session().bash("git commit -m x && cargo test", true, "Exit code 101\n[x 1a2b3c4] x");
    assert_eq!(failed_later.read().0.commits, 1, "git said so");
}

#[test]
fn a_long_script_is_not_searched_and_may_have_changed_anything() {
    let long = |unit: &str| format!("python3 - <<'E'\n{}\nE", unit.repeat((250 << 10) / unit.len()));
    let start = std::time::Instant::now();
    for unit in ["open(.write_text(", "open(a File.write(", "print(1)\n"] {
        let tested = session()
            .edit()
            .bash("cargo test", false, CARGO_OK)
            .bash(&long(unit), false, "")
            .tested();
        assert_eq!(tested, None, "{unit}");
    }
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}
