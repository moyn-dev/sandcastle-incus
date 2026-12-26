//! What a test of Workstations starts from: a sign-up approved in a browser, a key, a Box on a
//! Workstation's list, and a fake Launch Project whose Boxes each have a fake T3 that keeps its
//! sessions and pairings, so a reconcile's revocations can be read back.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use app::actions::workstations::{LinkChoice, WorkstationId};
use app::models::{BoxRecord, Workstation};
use laravel::model::update;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use super::cli::*;

/// The pairing code every fake Box makes. No log line, row, prop or error may hold it.
pub const CODE: &str = "PAIRCODE7XK2Q9";

pub const HOSTNAME: &str = "bobs-laptop";

/// One Box's T3 as the fake keeps it. Times are seconds in the Box's own clock.
#[derive(Clone, Debug, Default)]
pub struct FakeT3 {
    pub sessions: Vec<(String, i64, Vec<String>)>,
    pub pairings: Vec<(String, i64, i64, Vec<String>)>,
    /// The Box makes codes with every scope, as a T3 that ignores `--scope` would.
    pub wider: bool,
    /// A thread runs.
    pub working: bool,
    /// The linked-environments switch fails.
    pub links_off: bool,
    pub revoked_sessions: Vec<String>,
    pub revoked_pairings: Vec<String>,
    /// How many times the Kitchen connected to the Box.
    pub connects: usize,
}

/// The fake Launch Project: Machines with whether they run, each with its T3, and the Boxes' clock.
#[derive(Clone)]
pub struct Project {
    pub machines: Arc<Mutex<Vec<(String, bool)>>>,
    pub t3: Arc<Mutex<HashMap<String, FakeT3>>>,
    pub clock: Arc<Mutex<i64>>,
}

impl Project {
    pub fn new() -> Self {
        Self {
            machines: Arc::default(),
            t3: Arc::default(),
            clock: Arc::new(Mutex::new(Timestamp::from(laravel::now()).as_second())),
        }
    }

    pub fn run(&self, machine: &str) {
        let mut machines = self.machines.lock().unwrap();
        machines.retain(|(name, _)| name != machine);
        machines.push((machine.to_owned(), true));
        self.t3.lock().unwrap().entry(machine.to_owned()).or_default();
    }

    pub fn stop(&self, machine: &str) {
        for entry in self.machines.lock().unwrap().iter_mut() {
            if entry.0 == machine {
                entry.1 = false;
            }
        }
    }

    pub fn t3(&self, machine: &str) -> FakeT3 {
        self.t3.lock().unwrap().get(machine).cloned().unwrap_or_default()
    }

    pub fn with_t3(&self, machine: &str, change: impl FnOnce(&mut FakeT3)) {
        change(self.t3.lock().unwrap().entry(machine.to_owned()).or_default());
    }

    pub fn now(&self) -> i64 {
        *self.clock.lock().unwrap()
    }

    pub fn advance(&self, seconds: i64) {
        *self.clock.lock().unwrap() += seconds;
    }

    /// A session the newest pairing became, issued inside its window.
    pub fn redeem(&self, machine: &str, session: &str) {
        self.with_t3(machine, |t3| {
            let (_, created, _, scopes) = t3.pairings.last().cloned().expect("a pairing");
            t3.pairings.pop();
            t3.sessions.push((session.to_owned(), created + 10, scopes));
        });
    }

    /// `sc` for `process::fake()`. Call `.prevent_stray_processes()` on it and keep it.
    pub fn fake(&self) -> ProcessFake {
        let listed = self.machines.clone();
        let (links, pairing, allow, read) = (self.clone(), self.clone(), self.clone(), self.clone());

        process::fake()
            .with("sc ls --json *", move |_: &Invocation| {
                let entries: Vec<Value> = listed
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(name, running)| {
                        json!({
                            "name": name, "kind": "machine",
                            "state": if *running { "running" } else { "stopped" },
                            "privateIP": "10.0.0.5",
                            "publicHostnames": [format!("{name}.boxes.example.dev")],
                            "defaultPort": 3773,
                        })
                    })
                    .collect();
                let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] });
                process::result().output(listing.to_string())
            })
            .with("sc connect -q *bash -s -- workstation-links*", move |invocation: &Invocation| {
                links.on_links(invocation)
            })
            .with("sc connect -q *bash -s -- workstation-pairing*", move |invocation: &Invocation| {
                pairing.on_pairing(invocation)
            })
            .with("sc connect -q *linkedEnvironmentsEnabled*", move |invocation: &Invocation| {
                let machine = machine_of(invocation);
                let off = allow.with_count(&machine, |t3| t3.links_off);
                if off {
                    process::result().output("the Box has no jq").exit_code(1)
                } else {
                    process::result().output("on\n")
                }
            })
            .with("sc connect -q *bash -s*", move |invocation: &Invocation| {
                let machine = machine_of(invocation);
                let working = read.with_count(&machine, |t3| t3.working);
                let status = if working { "running" } else { "idle" };
                process::result().output(format!(
                    "Pairings: []\nDevices: []\nThreads: {}\n",
                    json!({ "threads": [{ "id": "t1", "title": "Work", "status": status, "pendingRuntimeRequest": null, "pendingBackgroundTasks": [] }] })
                ))
            })
    }

    fn with_count<T>(&self, machine: &str, read: impl FnOnce(&FakeT3) -> T) -> T {
        let mut all = self.t3.lock().unwrap();
        let t3 = all.entry(machine.to_owned()).or_default();
        t3.connects += 1;
        read(t3)
    }

    fn on_links(&self, invocation: &Invocation) -> process::FakeResult {
        let machine = machine_of(invocation);
        let input = String::from_utf8_lossy(invocation.input().unwrap_or_default()).into_owned();
        let ids = |name: &str| -> Vec<String> {
            input
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{name}='")))
                .map(|rest| {
                    rest.trim_end_matches('\'')
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let now = self.now();
        let mut all = self.t3.lock().unwrap();
        let t3 = all.entry(machine).or_default();
        t3.connects += 1;
        for id in ids("revoke_pairings") {
            t3.pairings.retain(|pairing| pairing.0 != id);
            t3.revoked_pairings.push(id);
        }
        for id in ids("revoke_sessions") {
            t3.sessions.retain(|session| session.0 != id);
            t3.revoked_sessions.push(id);
        }
        let sessions: Vec<Value> = t3
            .sessions
            .iter()
            .map(|(id, issued, scopes)| json!({ "sessionId": id, "issuedAt": at(*issued), "scopes": scopes }))
            .collect();
        let pairings: Vec<&String> = t3.pairings.iter().map(|pairing| &pairing.0).collect();
        process::result().output(format!(
            "Now: {}\nSessions: {}\nPairings: {}\n",
            at(now),
            json!(sessions),
            json!(pairings)
        ))
    }

    fn on_pairing(&self, invocation: &Invocation) -> process::FakeResult {
        let machine = machine_of(invocation);
        let input = String::from_utf8_lossy(invocation.input().unwrap_or_default()).into_owned();
        let asked: Vec<String> = input
            .lines()
            .find_map(|line| line.strip_prefix("scopes=("))
            .unwrap_or_default()
            .trim_end_matches(')')
            .split_whitespace()
            .filter(|word| *word != "--scope")
            .map(str::to_owned)
            .collect();
        let now = self.now();
        let mut all = self.t3.lock().unwrap();
        let t3 = all.entry(machine).or_default();
        t3.connects += 1;
        let scopes = if t3.wider {
            vec![
                "orchestration:read".to_owned(),
                "orchestration:operate".to_owned(),
                "access:write".to_owned(),
            ]
        } else {
            asked
        };
        let id = format!(
            "pairing-{}",
            t3.pairings.len() + t3.revoked_pairings.len() + t3.sessions.len() + 1
        );
        t3.pairings.push((id.clone(), now, now + 120, scopes.clone()));
        process::result().output(
            json!({ "id": id, "scopes": scopes, "credential": CODE, "createdAt": at(now), "expiresAt": at(now + 120) })
                .to_string(),
        )
    }
}

fn machine_of(invocation: &Invocation) -> String {
    invocation
        .command()
        .split_whitespace()
        .nth(3)
        .and_then(|path| path.rsplit('/').next())
        .unwrap_or_default()
        .to_owned()
}

fn at(second: i64) -> String {
    Timestamp::from_second(second).expect("a time").to_string()
}

/// A machine starts a sign-up. The answer carries the polling secret, so it is never cached.
pub async fn start_sign_up(app: &Application) -> Value {
    let answer = app
        .post("/api/workstation/sign-ups")
        .header("accept", "application/json")
        .json(json!({ "hostname": HOSTNAME, "t3_version": "0.1.17" }))
        .await;
    answer.assert_ok();
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    answer.json()
}

/// The person types the code, then approves with a name and an access.
pub async fn approve(app: &Application, browser: &TestResponse, code: &str, access: &str) -> TestResponse {
    app.post("/settings/workstations/approve")
        .with_cookies_from(browser)
        .form([("code", code)])
        .await
        .assert_ok();
    app.post("/settings/workstations/approve")
        .with_cookies_from(browser)
        .form([("code", code), ("confirm", "1"), ("name", ""), ("access", access)])
        .await
}

pub async fn poll(app: &Application, secret: &str) -> TestResponse {
    app.post("/api/workstation/sign-ups/poll")
        .header("accept", "application/json")
        .json(json!({ "secret": secret }))
        .await
}

/// A Workstation of the person signed in in `browser`, at `access`: its key and its row.
pub async fn workstation_of(app: &Application, browser: &TestResponse, access: &str) -> (String, Workstation) {
    let started = start_sign_up(app).await;
    approve(app, browser, started["user_code"].as_str().unwrap(), access)
        .await
        .assert_ok();
    let answer = poll(app, started["secret"].as_str().unwrap()).await.assert_ok().json();
    let key = answer["key"].as_str().expect("a key").to_owned();
    let id: WorkstationId = answer["workstation"]["id"].as_str().unwrap().parse().unwrap();
    let workstation = Workstation::find(id.0).await.unwrap().expect("the Workstation");

    (key, workstation)
}

/// Puts the Box on the Workstation's list by its own choice.
pub async fn choose(record: &BoxRecord, workstation: &Workstation) -> BoxRecord {
    let mut record = BoxRecord::find(record.id).await.unwrap().unwrap();
    let (stored, id) = LinkChoice::Workstation(workstation.workstation_id()).columns();
    update!(record {
        link_choice: stored,
        link_workstation_id: id,
    })
    .await
    .unwrap();
    BoxRecord::find(record.id).await.unwrap().unwrap()
}

/// The Workstation's request.
pub async fn ws_get(app: &Application, key: &str, path: &str) -> TestResponse {
    app.get(path).token(key).header("accept", "application/json").await
}

pub async fn ws_post(app: &Application, key: &str, path: &str, body: Value) -> TestResponse {
    app.post(path)
        .token(key)
        .header("accept", "application/json")
        .json(body)
        .await
}

pub async fn pairing(app: &Application, key: &str, record: &BoxRecord, renew: bool) -> TestResponse {
    ws_post(
        app,
        key,
        &format!("/api/workstation/boxes/B-{}/pairing", record.id),
        json!({ "renew": renew }),
    )
    .await
}

/// The person signed in in `browser` makes the Workstation's MCP token in Settings: the answer
/// is the one place it is shown.
pub async fn mcp_token_of(app: &Application, browser: &TestResponse, workstation: &Workstation) -> String {
    let made = app
        .post(format!(
            "/settings/workstations/{}/mcp-token",
            workstation.workstation_id()
        ))
        .with_cookies_from(browser)
        .header("accept", "application/json")
        .await;
    made.assert_ok();
    assert_eq!(made.header("cache-control"), Some("no-store"));
    made.json()["token"].as_str().expect("a token").to_owned()
}

/// A JSON-RPC request to `POST /mcp` with `bearer`.
pub async fn mcp(app: &Application, bearer: &str, method: &str, params: Value) -> TestResponse {
    app.post("/mcp")
        .token(bearer)
        .header("accept", "application/json")
        .json(json!({ "jsonrpc": "2.0", "id": "ws-1", "method": method, "params": params }))
        .await
}

/// A tool's answer for the Workstation's agents: its `result`, an error or not.
pub async fn mcp_tool(app: &Application, bearer: &str, name: &str, arguments: Value) -> Value {
    let answer = mcp(
        app,
        bearer,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
    .await
    .assert_ok()
    .json();
    answer["result"].clone()
}

/// The text of a tool's refusal, or a panic when the tool answered.
pub fn refusal_text(result: &Value) -> String {
    assert_eq!(result["isError"], true, "{result}");
    result["content"][0]["text"].as_str().unwrap().to_owned()
}
