//! What the insight says of a session's test runs, outcomes, time and loops, from the records the
//! agents write (`docs/session-insights.md`). A wrong "passed", "failed" or "not run" is worse
//! than an unknown one, so most cases here are about what a record does not settle.

use app::actions::agent_sessions::insights::{self, Facts};
use app::actions::agent_sessions::metrics::{self, Metrics};
use app::actions::agent_sessions::{claude, codex};
use app::models::Tested::{self, Failed, NotRun, Passed};
use serde_json::{Value, json};

/// A Claude Code session, one record a second unless it is told to wait.
#[derive(Default)]
struct Session {
    lines: Vec<String>,
    second: i64,
    calls: usize,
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
        record["cwd"] = json!("/w");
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
    let passed = || session().edit().bash("cargo test", false, "ok");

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

    assert_eq!(masked().tested(), None);
    assert_eq!(background("cargo test").tested(), Some(Passed));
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
        None,
        "read while it still ran"
    );
    for command in [
        "cargo test | tail",
        "cargo test; echo done",
        "cargo test || true",
        "cargo test &",
    ] {
        assert_eq!(after(command, "done"), None, "{command}");
    }
    for command in [
        "set -o pipefail; cargo test 2>&1 | tail -3",
        "set -e\ncargo test\necho done",
        "cargo test && git commit -m x",
        "exit 0 && cargo test",
        "cargo test $ARGS",
    ] {
        assert_eq!(after(command, "done"), None, "{command}");
    }
    for command in [
        "cd k && cargo test",
        "cargo fmt && cargo test",
        "A=b cargo test > /tmp/l 2>&1",
    ] {
        assert_eq!(after(command, "done"), Some(Passed), "{command}");
    }
    assert_eq!(after("cargo test 2>&1 | tail -3", CARGO_OK), Some(Passed));
    assert_eq!(
        after("cargo test 2>&1 | tee /tmp/l | tail -n 3", CARGO_OK),
        Some(Passed)
    );
    for (command, text) in [
        ("cargo test > /tmp/l 2>&1; tail -3 /tmp/l", CARGO_FAILED),
        ("cargo test 2>&1 | head -30", CARGO_OK),
        ("cargo test 2>&1 | tail -n +3", CARGO_OK),
        ("cargo test 2>&1 | grep 'result: ok'", CARGO_OK),
        ("cargo test 2>/dev/null | tail -3", CARGO_OK),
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
    assert_eq!(logged(CARGO_OK, "tail -20 /tmp/l"), None, "the exit code was not 0");
    assert_eq!(logged(CARGO_FAILED, "tail -20 /tmp/other"), None);
}

#[test]
fn a_failing_line_is_a_failed_test_only_when_the_test_failed_it() {
    let fails = |command: &str, text: &str| session().edit().bash(command, true, text).tested();

    assert_eq!(
        fails("cargo test", "Exit code 101\nno"),
        None,
        "no sign that a test ran"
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
        None
    );
    assert_eq!(fails("cargo test", "Command timed out after 2m"), None);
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
            .bash("cargo test", false, "ok")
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
        assert_eq!(then(command), None, "{command}");
    }
}

#[test]
fn a_test_run_is_seen_behind_what_stands_around_it() {
    for command in [
        "cargo test --no-run && cargo test",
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
        assert_eq!(after(command, "done"), Some(Passed), "{command}");
    }
    for command in [
        "npm list --version; npm test",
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
        None,
        "another runner's summary says nothing of cargo"
    );
    assert_eq!(after("npx tsc --noEmit | head", ""), None);
}

#[test]
fn a_merge_that_is_only_armed_is_no_merge() {
    let merged = |session: Session| session.read().0.pull_merged;
    let tool = |name: &str, input: Value| merged(session().calls(name, input).gives(false, "ok"));

    assert!(merged(session().bash("gh pr merge 3 --squash", false, "")));
    assert!(!merged(session().bash("gh pr merge 3 --squash --auto", false, "")));
    assert!(!merged(session().bash("gh pr merge 3 --auto=true", false, "")));
    assert!(merged(session().bash("gh pr merge 3 --auto=false", false, "")));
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
        .bash("cd k && git -C .. -c a=b commit -qm \"it's $(date)\" && git push && gh pr create --body \"$(cat <<'E'\nx\nE\n)\"", false, "")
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
    let cases: [(&str, bool, &str); 45] = [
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
    for (command, failed, text) in cases {
        assert_eq!(
            session().edit().bash(command, failed, text).tested(),
            None,
            "{command}: {text}"
        );
    }
    assert_eq!(
        session()
            .edit()
            .bash("go test ./... > /tmp/l 2>&1 &", false, "")
            .bash("tail /tmp/l", false, "ok  \texample.com/a\t0.1s")
            .tested(),
        None,
        "nothing says that it ended"
    );
    assert_eq!(
        after("npm run -w packages/a test", "ok"),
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
        ("aborted by user after 3.2s", (false, None)),
        ("Wall time: 3.2 seconds\naborted by user", (false, None)),
        (
            "Chunk ID: a\nProcess exited with code 0\nOutput:\n",
            (true, Some(Passed)),
        ),
        ("no word of an exit", (true, None)),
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
