//! `src/actions/t3.sh`, the script the Kitchen sends to a running Box to read its T3, run with the
//! real `bash` and `jq` against stand-ins for `t3` and `curl`. Each `t3` call starts Node, which
//! takes seconds on a busy Box, so the script must not wait for one before it starts the next.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/actions/t3.sh");
const TOKEN: &str = "abcdefghijklmnopqrstuvwxyz0123";

/// A `t3` that answers only once all three of the script's calls have started, and gives up
/// after five seconds: a script that runs them one after the other fails.
const T3: &str = r#"#!/bin/sh
dir=$(dirname "$0")
: > "$dir/started.$$"
tries=0
while [ "$(find "$dir" -name 'started.*' | wc -l)" -lt 3 ]; do
  tries=$((tries + 1))
  [ "$tries" -gt 50 ] && { echo "t3 ran alone" >&2; exit 1; }
  sleep 0.1
done
case "$*" in
  "auth pairing list --json") echo '[{"id":"p","expiresAt":"2026-12-19T15:00:00Z","token":"hidden"}]' ;;
  "auth session list --json")
    [ -e "$dir/fail-sessions" ] && exit 1
    echo '[{"sessionId":"s","issuedAt":"i","connected":true,"lastConnectedAt":"l","ipAddress":"hidden","client":{"label":"Phone","deviceType":"mobile"}}]' ;;
  "auth session issue --scope orchestration:read --ttl 5m --label Kitchen T3 --token-only") printf '\nTOKEN\n' ;;
  *) echo "unexpected: $*" >&2; exit 1 ;;
esac
"#;

const CURL: &str = r#"#!/bin/sh
case "$*" in
  *"Authorization: Bearer TOKEN"*/api/orchestration/shell)
    echo '{"threads":[{"id":"t1","title":"Fix","status":"running","updatedAt":"u","pendingRuntimeRequest":{"kind":"user_input","createdAt":"2026-12-19T10:00:00Z"},"latestVisibleMessage":{"role":"assistant","text":"Push?"}},{"id":"t2","title":"Deliver","status":"completed","activityRunStatus":null,"pendingBackgroundTasks":[{"kind":"command","command":"sleep 99 # hidden","id":"task-1"},{"kind":"subagent","prompt":"hidden"},{"kind":"monitor","taskId":"pull-request-watch:github.com/hidden/app#7"}]}]}' ;;
  */api/orchestration/shell) exit 22 ;;
esac
"#;

struct BoxDir(PathBuf);

impl BoxDir {
    fn new(name: &str) -> BoxDir {
        let path = std::env::temp_dir().join(format!("kitchen-t3-script-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("bin")).unwrap();
        let dir = BoxDir(path);
        dir.stand_in("t3", &T3.replace("TOKEN", TOKEN));
        dir.stand_in("curl", &CURL.replace("TOKEN", TOKEN));
        dir
    }

    fn stand_in(&self, name: &str, body: &str) {
        let path = self.0.join("bin").join(name);
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Runs the script as the Kitchen does: `bash -s` with `questions=…` and the script on stdin.
    fn read(&self) -> Output {
        let mut child = Command::new("bash")
            .arg("-s")
            .env_clear()
            .env("HOME", &self.0)
            .env(
                "PATH",
                format!("{}:{}", self.0.join("bin").display(), std::env::var("PATH").unwrap()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"questions=true\n").unwrap();
        stdin.write_all(&fs::read(SCRIPT).unwrap()).unwrap();
        drop(stdin);
        child.wait_with_output().unwrap()
    }
}

impl Drop for BoxDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn line(stdout: &str, prefix: &str) -> Value {
    let text = stdout
        .lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("no {prefix} in {stdout}"));
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_script_starts_the_t3_calls_together_and_prints_the_three_lines() {
    let dir = BoxDir::new("together");
    let output = dir.read();
    let stdout = String::from_utf8(output.stdout).unwrap();

    assert!(output.status.success(), "{stdout}");
    assert_eq!(
        line(&stdout, "Pairings: "),
        json!([{"id": "p", "expiresAt": "2026-12-19T15:00:00Z"}])
    );
    assert_eq!(line(&stdout, "Devices: ")[0]["sessionId"], "s");
    assert!(!stdout.contains("hidden"));
    let thread = &line(&stdout, "Threads: ")["threads"][0];
    assert_eq!(thread["id"], "t1");
    assert_eq!(thread["request"], "Push?");
    assert_eq!(thread["since"], "2026-12-19T10:00:00Z");
    assert_eq!(thread["pendingRuntimeRequest"], json!({"kind": "user_input"}));
}

#[test]
fn a_failed_t3_call_fails_the_read_with_no_line() {
    let dir = BoxDir::new("failed");
    fs::write(dir.0.join("bin").join("fail-sessions"), "").unwrap();
    let output = dir.read();

    assert!(!output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
}

#[test]
fn a_threads_background_tasks_leave_the_box_as_their_kinds_alone() {
    let dir = BoxDir::new("tasks");
    let stdout = String::from_utf8(dir.read().stdout).unwrap();

    assert!(!stdout.contains("hidden") && !stdout.contains("task-1"), "{stdout}");
    let threads = &line(&stdout, "Threads: ")["threads"];
    assert_eq!(threads[0]["pendingBackgroundTasks"], json!([]));
    assert_eq!(
        threads[1]["pendingBackgroundTasks"],
        json!([{"kind": "command"}, {"kind": "subagent"}])
    );
    let state = app::actions::t3::parse(&stdout).unwrap();
    assert_eq!(state.threads[1].state, app::actions::t3::ThreadState::Working);
    assert_eq!(state.threads[1].waits_on.commands, 1);
    assert_eq!(state.threads[1].waits_on.subagents, 1);
}
