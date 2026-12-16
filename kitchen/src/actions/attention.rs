use futures_util::{StreamExt, TryStreamExt, stream};
use laravel::{cache, prelude::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::cleanup::activity;
use crate::actions::github::GitHubSource;
use crate::actions::redact::Redactor;
use crate::actions::{reach, sc};
use crate::models::{BoxRecord, User};

#[derive(Serialize, Deserialize)]
struct Question {
    thread: String,
    title: String,
    asks: String,
    since: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    waiting: Vec<Question>,
    working: usize,
    settled: usize,
    linked_devices: Option<usize>,
}

#[derive(Serialize, Deserialize)]
enum State {
    Running(Snapshot),
    Stopped,
    Unknown,
}

fn key(record: &BoxRecord) -> String {
    format!("t3:snapshot:{}:{}", record.id, record.launched_at)
}

pub async fn waiting(user: &User) -> laravel::Result<Value> {
    let store = cache::store("database")?;
    let mut answers = Vec::new();
    let mut missing = Vec::new();
    for record in BoxRecord::query().get().await? {
        let source = reach::TokenFrom::Request(GitHubSource::Mcp);
        if reach::lost(user, &record, source).await?.is_some() {
            continue;
        }
        match store.get::<State>(&key(&record)).await? {
            Some(state) => answers.push((record.machine, state)),
            None => missing.push(record),
        }
    }
    if !missing.is_empty() {
        let machines = sc::machines().await.ok();
        let fresh = stream::iter(missing)
            .map(|record| {
                let machine = machines
                    .as_ref()
                    .and_then(|list| list.iter().find(|m| m.name == record.machine));
                async move {
                    let state = match machine.map(|m| m.state) {
                        Some(sc::MachineState::Running) => read(&record).await?,
                        Some(sc::MachineState::Stopped) => State::Stopped,
                        None => State::Unknown,
                    };
                    cache::store("database")?
                        .put(&key(&record), &state, 30.seconds())
                        .await?;
                    Ok::<_, laravel::Error>((record.machine, state))
                }
            })
            .buffer_unordered(8)
            .try_collect::<Vec<_>>()
            .await?;
        answers.extend(fresh);
    }
    answers.sort_by(|a, b| a.0.cmp(&b.0));
    let mut waiting = Vec::new();
    let mut unknown = Vec::new();
    for (machine, state) in answers {
        match state {
            State::Running(snapshot) => {
                for question in snapshot.waiting {
                    let mut row = json!(question);
                    row["box"] = json!(machine);
                    waiting.push(row);
                }
            }
            State::Unknown => unknown.push(machine),
            State::Stopped => {}
        }
    }
    Ok(json!({"waiting":waiting,"unknown":unknown}))
}

pub async fn summary(user: &User, machine: &str, state: &Value) -> laravel::Result<Value> {
    if state != "running" {
        return Ok(json!({"state":state}));
    }
    let record = reach::find_box(GitHubSource::Mcp, user, machine).await?;
    let store = cache::store("database")?;
    let key = key(&record);
    let state = match store.get::<State>(&key).await? {
        Some(state @ (State::Running(_) | State::Unknown)) => state,
        _ => {
            let state = read(&record).await?;
            store.put(&key, &state, 30.seconds()).await?;
            state
        }
    };
    Ok(match state {
        State::Running(snapshot) => json!({"state":"running","waiting":snapshot.waiting.len(),
            "working":snapshot.working,"settled":snapshot.settled,"linked_devices":snapshot.linked_devices}),
        _ => json!({"state":"unknown"}),
    })
}

async fn read(record: &BoxRecord) -> laravel::Result<State> {
    let known = Redactor::of_box(record).await?;
    let result = sc::connect(&record.name()?, "bash -s")?
        .input(format!("devices=yes\n{}", activity::SCRIPT))
        .timeout(45.seconds())
        .run()
        .await;
    Ok(match result {
        Ok(result) if result.successful() => parse(&result.output(), &known).map_or(State::Unknown, State::Running),
        _ => State::Unknown,
    })
}

fn parse(output: &str, known: &Redactor) -> Option<Snapshot> {
    let (header, body) = output.split_once("T3: threads\n")?;
    let devices = header
        .lines()
        .find_map(|line| line.strip_prefix("Devices: "))
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok());
    let mut snapshot = Snapshot {
        waiting: vec![],
        working: 0,
        settled: 0,
        linked_devices: devices.map(|devices| {
            devices
                .iter()
                .filter(|d| d["client"]["label"] != "Kitchen cleanup")
                .count()
        }),
    };
    for thread in activity::shell_threads(body)? {
        let request = &thread["pendingRuntimeRequest"];
        let status = thread["status"].as_str()?;
        let plan = thread["hasActionableProposedPlan"] == true;
        let blocked = thread["blockedOnThreadWait"] == true;
        let waiting = status == "waiting" || thread["activityRunStatus"] == "waiting";
        if request.is_object() || plan || (waiting && !blocked) {
            let latest = &thread["latestVisibleMessage"];
            let asks = if plan && request.is_null() {
                "Review the proposed plan."
            } else if request["kind"] == "approval" {
                "Review the pending approval in T3."
            } else if latest["role"] == "assistant" {
                latest["text"].as_str()?
            } else {
                "Open the thread in T3 to answer the pending request."
            };
            snapshot.waiting.push(Question {
                thread: known.text(thread["id"].as_str()?),
                title: known.text(thread["title"].as_str().unwrap_or_default()),
                asks: known.text(asks),
                since: request["createdAt"]
                    .as_str()
                    .or_else(|| thread["updatedAt"].as_str())
                    .map(|s| known.text(s)),
            });
        } else if blocked
            || activity::WORKING.contains(&status)
            || thread["activityRunStatus"]
                .as_str()
                .is_some_and(|s| activity::WORKING.contains(&s))
        {
            snapshot.working += 1;
        } else {
            snapshot.settled += 1;
        }
    }
    Some(snapshot)
}
