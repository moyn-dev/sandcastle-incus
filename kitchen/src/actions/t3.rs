//! T3 on a Box the caller has checked is running. Connecting starts a stopped Box.

use laravel::cache;
use laravel::time::ToSpan;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::sc;

#[derive(Serialize, Deserialize)]
pub struct State {
    pub devices: Vec<Device>,
    pub threads: Vec<Thread>,
    pub pairings: Vec<Pairing>,
}

#[derive(Serialize, Deserialize)]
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
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThreadState {
    Waiting,
    Working,
    Settled,
}

#[derive(Serialize, Deserialize)]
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
    let script = include_str!("t3.sh");
    let result = sc::connect(&machine.parse()?, "bash -s")?
        .input(format!("questions={questions}\n{script}"))
        .timeout(15.seconds())
        .run()
        .await;
    Ok(match result {
        Ok(result) if result.successful() => parse(&result.output()),
        _ => None,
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

fn parse(output: &str) -> Option<State> {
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
        });
    }
    Some(State {
        devices,
        threads,
        pairings,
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

fn thread_state(thread: &Value) -> Option<ThreadState> {
    let status = thread["status"].as_str()?;
    if !thread["pendingRuntimeRequest"].is_null() || thread["hasActionableProposedPlan"] == true {
        return Some(ThreadState::Waiting);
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
