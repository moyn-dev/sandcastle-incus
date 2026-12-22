//! Reading from a running Box when someone last worked on it.

use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::Value;

use crate::actions::launch::BoxName;
use crate::actions::sc;
use crate::actions::t3::{self, ThreadState};

/// Prints when an agent transcript was last written, then asks the Box's own T3 for its threads
/// with a token that may only read them and is valid five minutes. The token never leaves the
/// Box. Run with `bash -s`: the script is on stdin, so no command in it may read stdin.
const SCRIPT: &str = r#"[ -r "$HOME/.kitchen-setup/shell.sh" ] && . "$HOME/.kitchen-setup/shell.sh"
port=3773
newest=$(find "$HOME/.claude/projects" "$HOME/.codex/sessions" -type f -name '*.jsonl' -printf '%T@\n' 2>/dev/null | sort -n | tail -1)
echo "Sessions: ${newest%%.*}"
curl -s -o /dev/null -m 5 "http://127.0.0.1:$port" </dev/null
case $? in
  0) ;;
  7) echo "T3: down"; exit 0 ;;
  *) echo "T3: unknown"; exit 0 ;;
esac
token=$(t3 auth session issue --scope orchestration:read --ttl 5m --label 'Kitchen cleanup' --token-only 2>/dev/null </dev/null | grep -v '^[[:space:]]*$' | tail -1)
[[ $token =~ ^[A-Za-z0-9._~+/=-]{20,}$ ]] || { echo "T3: no token"; exit 0; }
answer=$(curl -s -m 20 -w '\n%{http_code}' -H "Authorization: Bearer $token" -H 'x-t3-orchestration-protocol: 2' "http://127.0.0.1:$port/api/orchestration/shell" </dev/null) || { echo "T3: unknown"; exit 0; }
case ${answer##*$'\n'} in
  200) echo "T3: threads"; printf '%s\n' "${answer%$'\n'*}" ;;
  401|403) echo "T3: refused" ;;
  *) echo "T3: unknown" ;;
esac
"#;

/// The times of a thread that say a person or an agent did something there.
const STAMPS: [&str; 5] = [
    "createdAt",
    "latestRunStartedAt",
    "latestRunCompletedAt",
    "latestUserMessageAt",
    "lastVisitedAt",
];

/// What a running Box said about its use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// An agent works in a thread now.
    Working,
    /// Nobody works now. The latest thing the Box knows of, if any, and what it was measured by
    /// when T3 does not run.
    Last(Option<Timestamp>, Option<String>),
    /// The Box did not say, with why.
    Unknown(String),
}

/// Asks the Box. A Box that does not answer is `Unknown`, never unused.
pub async fn read(name: &BoxName) -> laravel::Result<Seen> {
    let asked = sc::connect(name, "bash -s")?
        .input(SCRIPT)
        .timeout(2.minutes())
        .run()
        .await;

    Ok(match asked {
        Ok(result) if result.successful() => parse(&result.output()),
        _ => Seen::Unknown("the Box did not answer".to_owned()),
    })
}

/// Reads what `SCRIPT` printed.
pub fn parse(output: &str) -> Seen {
    let unknown = |why: &str| Seen::Unknown(why.to_owned());
    let mut sessions = None;
    let mut lines = output.lines();
    while let Some(line) = lines.next() {
        if let Some(second) = line.strip_prefix("Sessions: ") {
            sessions = second
                .trim()
                .parse::<i64>()
                .ok()
                .and_then(|second| Timestamp::from_second(second).ok());
            continue;
        }
        let Some(t3) = line.strip_prefix("T3: ") else {
            continue;
        };
        return match t3.trim() {
            "threads" => {
                let answer: String = lines.collect::<Vec<_>>().join("\n");
                match threads(&answer) {
                    Some((true, _)) => Seen::Working,
                    Some((false, last)) => Seen::Last(last.max(sessions), None),
                    None => unknown("T3 answered something the Kitchen cannot read"),
                }
            }
            // No T3, so nobody works through it: the launch, the pairings and the agent
            // sessions are what is left to go by.
            "down" => Seen::Last(
                sessions,
                Some("T3 is not running on it: measured by its last launch, pairing and agent session".to_owned()),
            ),
            "refused" => unknown("T3 refused the token it issued"),
            "no token" => unknown("T3 gave no token"),
            _ => unknown("T3 did not answer"),
        };
    }

    unknown("the Box did not say whether T3 runs")
}

/// Whether an agent works in a thread now, and the latest stamp of any thread. `None` when the
/// answer is not T3's, or when it lists threads and not one of their times can be read: then
/// nothing is known of when they were used.
fn threads(answer: &str) -> Option<(bool, Option<Timestamp>)> {
    let shell: Value = serde_json::from_str(answer).ok()?;
    let threads = shell.get("threads")?.as_array()?;

    let mut working = false;
    let mut last: Option<Timestamp> = None;
    for thread in threads {
        // `waiting` for a person is not work: that person may not come.
        working |= t3::thread_state(thread) == Some(ThreadState::Working);
        for stamp in STAMPS {
            let at = thread
                .get(stamp)
                .and_then(Value::as_str)
                .and_then(|at| at.parse::<Timestamp>().ok());
            last = last.max(at);
        }
    }

    if !threads.is_empty() && !working && last.is_none() {
        return None;
    }

    Some((working, last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn said(shell: &str) -> Seen {
        parse(&format!("Sessions: \nT3: threads\n{}\n", shell.replace('\n', " ")))
    }

    #[test]
    fn a_thread_waiting_on_background_tasks_is_work_and_one_without_is_not() {
        assert_eq!(
            said(include_str!("../../../tests/fixtures/t3-shell/command.json")),
            Seen::Working
        );
        assert_eq!(
            said(include_str!("../../../tests/fixtures/t3-shell/subagent.json")),
            Seen::Working
        );
        assert!(matches!(
            said(include_str!("../../../tests/fixtures/t3-shell/settled.json")),
            Seen::Last(Some(_), None)
        ));
        assert!(matches!(
            said(include_str!("../../../tests/fixtures/t3-shell/watch.json")),
            Seen::Last(Some(_), None)
        ));
    }

    #[test]
    fn a_run_paused_for_a_person_or_a_watched_pull_request_is_not_work() {
        let at = "2026-12-22T09:00:00Z";
        for thread in [
            json!({"status": "running", "pendingRuntimeRequest": {"kind": "approval"}, "createdAt": at}),
            json!({"status": "completed", "createdAt": at, "pendingBackgroundTasks": [
                {"kind": "monitor", "taskId": "pull-request-watch:github.com/acme/app#7"}]}),
        ] {
            let shell = json!({ "threads": [thread] }).to_string();
            assert!(matches!(said(&shell), Seen::Last(Some(_), None)), "{shell}");
        }
    }
}
