//! T3 on a Box the caller has checked is running. Connecting starts a stopped Box.

use laravel::cache;
use laravel::time::ToSpan;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::box_changes::{self, state::BoxState};
use crate::actions::sc;
use crate::actions::t3_version::Versions;

#[derive(Serialize, Deserialize)]
pub struct State {
    pub devices: Vec<Device>,
    pub threads: Vec<Thread>,
    pub pairings: Vec<Pairing>,
    #[serde(default)]
    pub versions: Versions,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub label: String,
    pub device_type: String,
    pub linked_at: String,
    pub connected: bool,
    pub last_active_at: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub state: ThreadState,
    #[serde(skip)]
    pub request: Option<String>,
    #[serde(skip)]
    pub since: Option<String>,
    /// The background work the thread waits on; all zero for a thread that waits on none.
    #[serde(skip)]
    pub waits_on: WaitsOn,
}

/// The background tasks a thread waits on, counted by what they are. Nothing else of a task is read.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WaitsOn {
    pub subagents: usize,
    pub commands: usize,
    pub other: usize,
}

/// T3 lists a watched pull request as a pending task too, but that waits on people (reviews, CI), not on
/// the thread's own work, so it makes no thread working. T3's own client tells them apart the same way.
const PULL_REQUEST_WATCH: &str = "pull-request-watch:";

/// The thread's pending background tasks that are its own work.
fn own_tasks(thread: &Value) -> impl Iterator<Item = &Value> {
    thread["pendingBackgroundTasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|task| {
            !task["taskId"]
                .as_str()
                .is_some_and(|id| id.starts_with(PULL_REQUEST_WATCH))
        })
}

impl WaitsOn {
    fn of(thread: &Value) -> Self {
        let mut waits = Self::default();
        for task in own_tasks(thread) {
            match task["kind"].as_str() {
                Some("subagent") => waits.subagents += 1,
                Some("command") => waits.commands += 1,
                _ => waits.other += 1,
            }
        }
        waits
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThreadState {
    Waiting,
    Working,
    Settled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pairing {
    pub id: String,
    #[serde(alias = "expiresAt")]
    pub expires_at: String,
}

pub enum Kind {
    Session,
    Pairing,
}

/// The list reuses even a failed read. The open sheet always asks the Box.
pub async fn read(machine: &str, fresh: bool) -> laravel::Result<Option<State>> {
    let store = cache::store("database")?;
    let key = format!("t3:{machine}");
    if !fresh && let Some(state) = store.get::<Option<State>>(&key).await? {
        return Ok(state);
    }

    let state = fetch(machine, false).await?;
    store.put(&key, &state, 30.seconds()).await?;
    Ok(state)
}

pub(crate) async fn fetch(machine: &str, questions: bool) -> laravel::Result<Option<State>> {
    Ok(fetch_with_state(machine, questions, false).await?.0)
}

/// T3's state and, when asked, the Box's own (`box_changes::state`, #548) in the same connection.
/// The Box's state comes first and also when T3 does not answer.
pub(crate) async fn fetch_with_state(
    machine: &str,
    questions: bool,
    with_state: bool,
) -> laravel::Result<(Option<State>, Option<BoxState>)> {
    let script = include_str!("t3.sh");
    let script = if with_state {
        script.replacen(
            "set -eo pipefail\n",
            &format!("{}set -eo pipefail\n", box_changes::state::prelude()),
            1,
        )
    } else {
        script.to_owned()
    };
    let result = sc::connect(&machine.parse()?, "bash -s")?
        .input(format!("questions={questions}\n{script}"))
        // The Box's state runs first, in the same connection, and takes its own time.
        .timeout((if with_state { 30 } else { 15 }).seconds())
        .run()
        .await;
    Ok(match result {
        Ok(result) => {
            let output = result.output();
            let state = with_state.then(|| BoxState::parse(&output)).flatten();
            (result.successful().then(|| parse(&output)).flatten(), state)
        }
        Err(_) => (None, None),
    })
}

pub async fn forget(machine: &str) -> laravel::Result<()> {
    cache::store("database")?.forget(&format!("t3:{machine}")).await?;
    Ok(())
}

pub async fn revoke(machine: &str, kind: Kind, id: &str) -> laravel::Result<bool> {
    if !valid_id(id) {
        return Ok(false);
    }
    let kind = match kind {
        Kind::Session => "session",
        Kind::Pairing => "pairing",
    };
    let command = format!(". ~/.kitchen-setup/shell.sh && t3 auth {kind} revoke {id}");
    let result = sc::connect(&machine.parse()?, &command)?
        .timeout(15.seconds())
        .run()
        .await;
    forget(machine).await?;
    Ok(result.is_ok_and(|result| result.successful()))
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub fn parse(output: &str) -> Option<State> {
    let line = |prefix| output.lines().find_map(|line| line.strip_prefix(prefix));
    let pairings = serde_json::from_str(line("Pairings: ")?).ok()?;
    let sessions: Vec<Value> = serde_json::from_str(line("Devices: ")?).ok()?;
    let shell: Value = serde_json::from_str(line("Threads: ")?).ok()?;

    let mut devices = Vec::new();
    for session in sessions {
        let client = &session["client"];
        let label = client["label"].as_str().unwrap_or("Unknown device");
        if matches!(label, "Kitchen cleanup" | "Kitchen T3") {
            continue;
        }
        devices.push(Device {
            id: session["sessionId"].as_str()?.to_owned(),
            label: device_label(client, label),
            device_type: client["deviceType"].as_str().unwrap_or("unknown").to_owned(),
            linked_at: session["issuedAt"].as_str()?.to_owned(),
            connected: session["connected"].as_bool()?,
            last_active_at: session["lastConnectedAt"].as_str().map(str::to_owned),
        });
    }

    let mut threads = Vec::new();
    for thread in shell["threads"].as_array()? {
        threads.push(Thread {
            id: thread["id"].as_str()?.to_owned(),
            title: thread["title"].as_str()?.to_owned(),
            state: thread_state(thread)?,
            request: thread["request"].as_str().map(str::to_owned),
            since: thread["since"].as_str().map(str::to_owned),
            waits_on: WaitsOn::of(thread),
        });
    }
    Some(State {
        devices,
        threads,
        pairings,
        versions: line("Versions: ").map(Versions::parse).unwrap_or_default(),
    })
}

fn device_label(client: &Value, label: &str) -> String {
    if label != "Unknown device" && label != "Kitchen launch" && !label.starts_with("Kitchen launch ") {
        return label.to_owned();
    }
    match (client["browser"].as_str(), client["os"].as_str()) {
        (Some(browser), Some(os)) => format!("{browser} on {os}"),
        (Some(browser), None) => browser.to_owned(),
        (None, Some(os)) => format!("T3 app on {os}"),
        (None, None) => "Unknown device".to_owned(),
    }
}

/// A thread's state from a T3 thread, as the shell answers it or as `t3.sh` projects it.
pub(crate) fn thread_state(thread: &Value) -> Option<ThreadState> {
    let status = thread["status"].as_str()?;
    if !thread["pendingRuntimeRequest"].is_null() || thread["hasActionableProposedPlan"] == true {
        return Some(ThreadState::Waiting);
    }
    // A thread that waits on its own subagents, commands or monitors works, whatever its run says.
    if own_tasks(thread).next().is_some() {
        return Some(ThreadState::Working);
    }
    // A parent blocked on another thread needs no answer from the person.
    let activity = thread["activityRunStatus"].as_str().unwrap_or(status);
    Some(match activity {
        "waiting" if thread["blockedOnThreadWait"] != true => ThreadState::Waiting,
        "queued" | "preparing" | "starting" | "running" | "waiting" => ThreadState::Working,
        _ => ThreadState::Settled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_only_device_and_pairing_metadata() {
        let state = parse(r#"Pairings: [{"id":"p","expiresAt":"2026-12-16T15:19:30.475Z","token":"hidden"}]
Devices: [{"client":{"label":"Kitchen cleanup"}},{"client":{"label":"Kitchen T3"}},{"sessionId":"s","client":{"label":"Phone","deviceType":"mobile","ipAddress":"hidden"},"connected":true,"issuedAt":"start","lastConnectedAt":"last"},{"sessionId":"d","client":{"label":"Kitchen launch example","os":"Linux","browser":"Chrome"},"connected":false,"issuedAt":"then","lastConnectedAt":null}]
Threads: {"threads":[]}"#).unwrap();

        assert_eq!(state.pairings[0].id, "p");
        assert_eq!(state.pairings[0].expires_at, "2026-12-16T15:19:30.475Z");
        assert_eq!(state.devices.len(), 2);
        assert!(state.devices[0].connected);
        assert_eq!(state.devices[0].last_active_at.as_deref(), Some("last"));
        assert_eq!(state.devices[1].label, "Chrome on Linux");
        assert!(!state.devices[1].connected);
        assert!(state.devices[1].last_active_at.is_none());
        assert!(!serde_json::to_string(&state).unwrap().contains("hidden"));
    }

    #[test]
    fn requests_and_plans_take_precedence_over_run_status() {
        use ThreadState::*;
        for (fields, expected) in [
            (
                json!({"status":"running","pendingRuntimeRequest":{"kind":"approval"}}),
                Waiting,
            ),
            (json!({"status":"completed","hasActionableProposedPlan":true}), Waiting),
            (
                json!({"status":"waiting","pendingRuntimeRequest":{"kind":"user_input"}}),
                Waiting,
            ),
            (json!({"status":"running","blockedOnThreadWait":true}), Working),
            (json!({"status":"idle","activityRunStatus":"running"}), Working),
            (json!({"status":"queued"}), Working),
            (json!({"status":"completed","settledAt":null}), Settled),
            (json!({"status":"idle"}), Settled),
        ] {
            assert_eq!(thread_state(&fields), Some(expected), "{fields}");
        }
    }

    const COMMAND: &str = include_str!("../../tests/fixtures/t3-shell/command.json");
    const SUBAGENT: &str = include_str!("../../tests/fixtures/t3-shell/subagent.json");
    const SETTLED: &str = include_str!("../../tests/fixtures/t3-shell/settled.json");
    const WATCH: &str = include_str!("../../tests/fixtures/t3-shell/watch.json");

    /// The Box's real shell answer, read as the Kitchen reads what `t3.sh` prints.
    fn read(shell: &str) -> Vec<Thread> {
        parse(&format!(
            "Pairings: []\nDevices: []\nThreads: {}",
            shell.replace('\n', " ")
        ))
        .unwrap()
        .threads
    }

    fn deliver(threads: &[Thread]) -> &Thread {
        threads.iter().find(|thread| thread.title == "Deliver #526").unwrap()
    }

    #[test]
    fn a_thread_waiting_on_its_background_tasks_is_working() {
        for (shell, waits_on) in [
            (
                COMMAND,
                WaitsOn {
                    commands: 2,
                    ..WaitsOn::default()
                },
            ),
            (
                SUBAGENT,
                WaitsOn {
                    subagents: 1,
                    ..WaitsOn::default()
                },
            ),
            (SETTLED, WaitsOn::default()),
            (WATCH, WaitsOn::default()),
        ] {
            let threads = read(shell);
            let main = deliver(&threads);
            let expected = if waits_on == WaitsOn::default() {
                ThreadState::Settled
            } else {
                ThreadState::Working
            };
            assert_eq!(main.state, expected);
            assert_eq!(main.waits_on, waits_on);
            for thread in threads.iter().filter(|thread| thread.title != "Deliver #526") {
                assert_eq!(thread.state, ThreadState::Settled, "{}", thread.title);
                assert_eq!(thread.waits_on, WaitsOn::default());
            }
        }
    }

    #[test]
    fn a_person_waited_for_comes_before_background_tasks() {
        let mut shell: Value = serde_json::from_str(COMMAND).unwrap();
        for (field, value) in [
            ("pendingRuntimeRequest", json!({"kind": "approval"})),
            ("hasActionableProposedPlan", json!(true)),
        ] {
            let thread = shell["threads"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|thread| thread["title"] == "Deliver #526")
                .unwrap();
            thread[field] = value;
            assert_eq!(thread_state(thread), Some(ThreadState::Waiting), "{field}");
        }
    }

    #[test]
    fn a_watched_pull_request_is_no_work_of_the_thread() {
        let watch = json!({"kind": "monitor", "taskId": "pull-request-watch:github.com/acme/app#7"});
        let thread = json!({"status": "completed", "pendingBackgroundTasks": [watch]});
        assert_eq!(thread_state(&thread), Some(ThreadState::Settled));
        assert_eq!(WaitsOn::of(&thread), WaitsOn::default());

        let monitor = json!({"kind": "monitor", "taskId": "b7x2k9"});
        let thread = json!({"status": "completed", "pendingBackgroundTasks": [watch, monitor]});
        assert_eq!(thread_state(&thread), Some(ThreadState::Working));
        assert_eq!(WaitsOn::of(&thread).other, 1);
    }

    #[test]
    fn every_kind_of_task_counts_and_beats_a_waiting_run() {
        let thread = json!({"status": "waiting", "pendingBackgroundTasks": [
            {"kind": "subagent"}, {"kind": "subagent"}, {"kind": "command"}, {"kind": "monitor"}, {}]});
        assert_eq!(thread_state(&thread), Some(ThreadState::Working));
        assert_eq!(
            WaitsOn::of(&thread),
            WaitsOn {
                subagents: 2,
                commands: 1,
                other: 2
            }
        );
    }

    #[test]
    fn distinguishes_no_links_from_an_incomplete_read() {
        let output = "Pairings: []\nDevices: []\nThreads: {\"threads\":[]}";
        assert!(parse(output).unwrap().pairings.is_empty());
        assert!(parse("Devices: []\nThreads: {}").is_none());
        assert!(parse(&output.replace("[]", "broken")).is_none());
    }

    #[test]
    fn revoke_accepts_only_one_non_option_shell_word() {
        assert!(valid_id("1388f8e9-ef9a-440e-adff-95a827a4b830"));
        for id in ["", "--help", "a b", "a;echo", "a\nb", "$(id)"] {
            assert!(!valid_id(id));
        }
    }
}
