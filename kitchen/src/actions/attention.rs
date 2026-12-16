use futures_util::{StreamExt, TryStreamExt, stream};
use laravel::{cache, prelude::*};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::actions::github::GitHubSource;
use crate::actions::redact::Redactor;
use crate::actions::t3::{self, ThreadState};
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
    linked_devices: usize,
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
    let Some(state) = t3::fetch(&record.machine, true).await? else {
        return Ok(State::Unknown);
    };
    let mut snapshot = Snapshot {
        waiting: vec![],
        working: 0,
        settled: 0,
        linked_devices: state.devices.len(),
    };
    for thread in state.threads {
        match thread.state {
            ThreadState::Waiting => snapshot.waiting.push(Question {
                thread: known.text(&thread.id),
                title: known.text(&thread.title),
                asks: known.text(
                    thread
                        .request
                        .as_deref()
                        .unwrap_or("Open the thread in T3 to answer the pending request."),
                ),
                since: thread.since.map(|s| known.text(&s)),
            }),
            ThreadState::Working => snapshot.working += 1,
            ThreadState::Settled => snapshot.settled += 1,
        }
    }
    Ok(State::Running(snapshot))
}
