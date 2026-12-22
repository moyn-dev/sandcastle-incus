//! The Dashboard's T3 threads (#462): each Box's threads on its row status and the person's
//! waiting threads in the `attention` prop, read from what the `t3-attention` tick cached alone.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use app::actions::box_usage;
use app::models::BoxActivitySample;
use laravel::model::{row, update};
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Value, json};
use support::activity_home::{Agent, BoxHome};
use support::cli::*;

fn listing(running: &[&str], stopped: &[&str]) -> String {
    let entry = |name: &&str, state| json!({"name": name, "kind": "machine", "state": state});
    let entries: Vec<Value> = running
        .iter()
        .map(|name| entry(name, "running"))
        .chain(stopped.iter().map(|name| entry(name, "stopped")))
        .collect();
    json!({"listings": [{"path": PROJECT, "entries": entries}]}).to_string()
}

fn t3(threads: Value) -> String {
    format!("Pairings: []\nDevices: []\nThreads: {}", json!({ "threads": threads }))
}

fn asking(id: &str, title: &str, request: &str) -> Value {
    json!({"id": id, "title": title, "status": "running", "since": "2026-12-19T10:00:00Z",
        "pendingRuntimeRequest": {"kind": "user_input"}, "request": request})
}

fn running_thread(id: &str) -> Value {
    json!({"id": id, "title": format!("Thread {id}"), "status": "running"})
}

fn waiting_and_working() -> String {
    t3(json!([
        asking("ask", "Deploy", "Deploy to production?"),
        {"id": "run", "title": "Thread run", "status": "completed",
            "pendingBackgroundTasks": [{"kind": "subagent"}, {"kind": "command"}, {"kind": "command"}]},
        {"id": "done", "title": "Done", "status": "idle"},
    ]))
}

type Answer = Arc<Mutex<String>>;

/// `sc ls` lists `ada-demo-1` running and `ada-demo-2` stopped; `ada-demo-1`'s T3 answers what
/// `answer` holds at the time.
fn sandcastle(answer: &Answer) -> ProcessFake {
    let answer = answer.clone();
    process::fake()
        .with("sc ls --json *", listing(&["ada-demo-1"], &["ada-demo-2"]))
        .with("sc connect -q */ada-demo-1 -- *bash -s*", move |_: &Invocation| {
            process::result().output(answer.lock().unwrap().clone())
        })
        .prevent_stray_processes()
}

fn connects(processes: &ProcessFake) -> usize {
    processes
        .ran()
        .iter()
        .filter(|run| run.command().starts_with("sc connect"))
        .count()
}

/// Two activity samples of the Box a minute apart, in which 1000 input and 100 output tokens
/// grew, and the thread `ask` with its agent (T3's provider name) and newest tool, stored as a
/// sample from before a thread's tool had its text.
async fn sampled(box_id: u64) -> laravel::Result<Timestamp> {
    let now = Timestamp::from(laravel::now());
    let rows: Vec<_> = [(2_i64, 0_i64), (1, 1000)]
        .into_iter()
        .map(|(minutes_ago, tokens)| {
            row!(BoxActivitySample {
                machine: "ada-demo-1",
                box_id: Some(box_id),
                sampled_at: now - SignedDuration::from_mins(minutes_ago),
                input_tokens: tokens,
                output_tokens: tokens / 10,
                tool_calls: 3_i64,
                tool_errors: 1_i64,
                prompts: 1_i64,
                agents: "{}",
                last_prompt_at: None::<Timestamp>,
                last_prompt: None::<String>,
                last_tool_at: None::<Timestamp>,
                last_tool_kind: None::<String>,
                last_tool: None::<String>,
                last_tool_failed: false,
                models: "{}",
                threads: Some(
                    json!({"ask": {"title": "Deploy", "agent": "claudeAgent", "tool_calls": 3,
                    "tool_errors": 1, "prompts": 1, "last_at": now.to_string(),
                    "last_tool": {"at": now.to_string(), "name": "Read", "failed": true}}})
                    .to_string()
                ),
                tools: Some("{}".to_owned()),
                errors: Some("[]".to_owned()),
            })
        })
        .collect();
    BoxActivitySample::insert(rows).await?;
    Ok(now)
}

#[laravel::test(app = simulated_app)]
async fn the_dashboard_shows_the_threads_the_tick_read_and_reaches_no_box(app: Application) -> laravel::Result<()> {
    let ada = sign_in(
        &app,
        &Person::new("ada")
            .writes("moyn-dev/demo")
            .with("failing", "moyn-dev/demo#11")
            .with("heads", "moyn-dev/demo#11=issues/1"),
    )
    .await;
    let (one, _) = launched_box("ada", "demo", 1).await?;
    launched_box("ada", "demo", 2).await?;
    let at = sampled(one.id).await?.to_string();
    let answer: Answer = Arc::new(Mutex::new(waiting_and_working()));
    let processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    let read = connects(&processes);
    assert_eq!(read, 1);

    let status = app
        .get("/boxes/ada-demo-1/status")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .json();
    let threads = &status["threads"];
    assert_eq!(threads["stale"], false);
    assert!(threads["observed_at"].is_string());
    assert_eq!(threads["threads"].as_array().unwrap().len(), 3);
    assert_eq!(
        threads["threads"][0],
        json!({"title": "Deploy", "state": "waiting", "question": "Deploy to production?",
            "asked_at": "2026-12-19T10:00:00Z", "waits_on": {"subagents": 0, "commands": 0, "other": 0}, "detail": {"agent": "claude", "prompts": 1,
            "tool_calls": 3, "tool_errors": 1, "last_at": at,
            "last_tool": {"at": at, "name": "Read", "text": null, "failed": true}}})
    );
    assert_eq!(
        threads["threads"][1],
        json!({"title": "Thread run", "state": "working", "question": null, "asked_at": null, "waits_on": {"subagents": 1, "commands": 2, "other": 0}, "detail": null})
    );
    assert_eq!(threads["threads"][2]["state"], "settled");
    let stopped = app
        .get("/boxes/ada-demo-2/status")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .json();
    assert_eq!(stopped["threads"], Value::Null);

    let page = app.get("/").with_cookies_from(&ada).await.assert_inertia();
    let page = page
        .equals(
            "attention.summary",
            json!({"waiting": 1, "working": 1, "boxes_running": 1, "tokens_last_hour": 1100, "failing_pulls": 1}),
        )
        .equals(
            "attention.waiting",
            json!([{"box_id": one.box_id().to_string(), "machine": "ada-demo-1", "thread_title": "Deploy",
                "agent": "claude", "question": "Deploy to production?",
                "asked_at": "2026-12-19T10:00:00Z", "can_reach": true}]),
        )
        .etc();
    let ran = processes.ran().len();
    page.reload_only(&["attention"])
        .await
        .equals("attention.summary.waiting", 1)
        .missing("boxes")
        .missing("counts")
        .etc();
    assert_eq!(processes.ran().len(), ran, "the poll of the attention runs no sc");
    assert_eq!(
        connects(&processes),
        read,
        "no page, prop or status request reaches a Box"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_runs_an_older_t3_shows_its_versions_and_the_update(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    launched_box("ada", "demo", 1).await?;
    let read = t3(json!([running_thread("run")]));
    let answer: Answer = Arc::new(Mutex::new(format!(
        "{read}\nVersions: {}",
        json!({"running": "0.0.9", "installed": "0.0.10"})
    )));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    let shown = app
        .get("/boxes/ada-demo-1/status")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .json();
    let versions = &shown["threads"]["t3"];
    assert_eq!(
        (&versions["running"], &versions["installed"]),
        (&json!("0.0.9"), &json!("0.0.10"))
    );
    assert!(versions["update"].is_string());

    // A Box that does not say its version still shows its threads, and offers no update.
    *answer.lock().unwrap() = read;
    app.tick("t3-attention").await?;
    let shown = app
        .get("/boxes/ada-demo-1/status")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .json();
    assert_eq!(shown["threads"]["threads"].as_array().unwrap().len(), 1);
    assert_eq!(
        shown["threads"]["t3"],
        json!({"running": null, "installed": null, "update": null})
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_question_shows_after_a_tick_and_goes_when_the_next_says_the_thread_works(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([running_thread("ask")]))));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    let page = app.get("/").with_cookies_from(&ada).await.assert_inertia();
    let page = page.equals("attention.summary.waiting", 0).etc();
    *answer.lock().unwrap() = t3(json!([asking("ask", "Deploy", "Deploy now?")]));
    app.tick("t3-attention").await?;
    page.reload_only(&["attention"])
        .await
        .equals("attention.summary.waiting", 1)
        .equals("attention.waiting.0.question", "Deploy now?")
        .etc();
    *answer.lock().unwrap() = t3(json!([running_thread("ask")]));
    app.tick("t3-attention").await?;
    page.reload_only(&["attention"])
        .await
        .equals("attention.summary.waiting", 0)
        .equals("attention.summary.working", 1)
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_old_read_shows_its_threads_stale_with_their_age_and_counts_nothing(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(waiting_and_working()));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;

    app.travel(46.seconds());
    let status = app
        .get("/boxes/ada-demo-1/status")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .json();
    assert_eq!(status["threads"]["stale"], true);
    assert_eq!(status["threads"]["threads"].as_array().unwrap().len(), 3);
    assert_eq!(status["threads"]["threads"][0]["state"], "waiting");
    assert!(status["threads"]["observed_at"].is_string());
    app.get("/")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("attention.summary.waiting", 0)
        .equals("attention.summary.boxes_running", 0)
        .equals("attention.waiting", json!([]))
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launcher_alone_box_waits_for_its_launcher_alone(app: Application) -> laravel::Result<()> {
    let carol = sign_in(&app, &Person::new("carol").writes("moyn-dev/demo")).await;
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (mut record, _) = launched_box("ada", "demo", 1).await?;
    update!(record { launcher_token: true }).await?;
    let answer: Answer = Arc::new(Mutex::new(waiting_and_working()));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;

    app.get("/")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("attention.summary.waiting", 1)
        .etc();
    app.get("/")
        .with_cookies_from(&carol)
        .await
        .assert_inertia()
        .equals("attention.summary.waiting", 0)
        .equals("attention.waiting", json!([]))
        .etc();
    app.get("/boxes/ada-demo-1/status")
        .with_cookies_from(&carol)
        .await
        .assert_not_found();

    Ok(())
}

const STATS: &str = "sc stats --project boxes --json";

/// What each running Box's T3 answers at the time: its `t3.sh` output, or `None` for a read that
/// fails as a timed-out one does.
type Answers = Arc<Mutex<BTreeMap<String, Option<String>>>>;

/// A Launch Project whose `boxes` all run: `sc stats` lists them, each Box's `activity.py` prints
/// what the real script printed for its home, and its T3 answers what `answers` holds.
fn running_boxes(boxes: &[(&str, &BoxHome)], answers: &Answers) -> ProcessFake {
    let names: Vec<&str> = boxes.iter().map(|(name, _)| *name).collect();
    let stats: Vec<Value> = names
        .iter()
        .map(|name| {
            json!({"name": name, "state": "running", "cpuUsageNs": 0, "cpuAllowanceNs": 1_000_000_000_i64,
                "memoryUsageBytes": 1_i64 << 30, "memoryPeakBytes": 1_i64 << 30, "memoryLimitBytes": 4_i64 << 30})
        })
        .collect();
    let mut fake = process::fake()
        .with("sc ls --json *", listing(&names, &[]))
        .with(STATS, process::result().output(json!(stats).to_string()));
    for (name, home) in boxes {
        fake = fake.with(
            &format!("sc connect -q */{name} -- *python3 -*"),
            process::result().output(home.activity()),
        );
        let answers = answers.clone();
        let machine = name.to_string();
        fake = fake.with(
            &format!("sc connect -q */{name} -- *bash -s*"),
            move |_: &Invocation| match answers.lock().unwrap().get(&machine).cloned().flatten() {
                Some(output) => process::result().output(output),
                None => process::result().error_output("t3: timed out\n").exit_code(1),
            },
        );
    }
    fake.prevent_stray_processes()
}

/// Claude Code's thread waits, Codex's works and agy's has settled, so a count tells which
/// provider it came from.
fn thread_of(agent: Agent) -> Value {
    match agent {
        Agent::Claude => asking(agent.thread(), agent.title(), "Push the fix?"),
        Agent::Codex => json!({"id": agent.thread(), "title": agent.title(), "status": "running"}),
        Agent::Agy => json!({"id": agent.thread(), "title": agent.title(), "status": "idle"}),
    }
}

fn state_of(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "waiting",
        Agent::Codex => "working",
        Agent::Agy => "settled",
    }
}

async fn row(app: &Application, person: &TestResponse, machine: &str) -> Value {
    app.get(format!("/boxes/{machine}/status"))
        .with_cookies_from(person)
        .await
        .assert_ok()
        .json()
}

#[laravel::test(app = simulated_app)]
async fn each_provider_alone_and_mixed_shows_its_threads_agent_counts_and_activity(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let combinations: [&[Agent]; 4] = [&[Agent::Claude], &[Agent::Codex], &[Agent::Agy], &Agent::ALL];
    let mut homes = Vec::new();
    for (n, agents) in combinations.iter().enumerate() {
        let (record, _) = launched_box("ada", "demo", n as u64 + 1).await?;
        homes.push((record.machine.clone(), BoxHome::of(&format!("mix-{n}"), agents, true)));
    }
    let answers: Answers = Arc::new(Mutex::new(
        homes
            .iter()
            .zip(combinations)
            .map(|((machine, _), agents)| {
                let threads: Vec<Value> = agents.iter().map(|agent| thread_of(*agent)).collect();
                (machine.clone(), Some(t3(json!(threads))))
            })
            .collect(),
    ));
    let boxes: Vec<(&str, &BoxHome)> = homes.iter().map(|(m, h)| (m.as_str(), h)).collect();
    let _processes = running_boxes(&boxes, &answers);
    box_usage::sample().await?;
    app.tick("t3-attention").await?;

    for ((machine, _), agents) in homes.iter().zip(combinations) {
        let status = row(&app, &ada, machine).await;
        let threads = &status["threads"];
        assert_eq!(threads["stale"], false, "{machine}");
        let shown = threads["threads"].as_array().unwrap();
        assert_eq!(shown.len(), agents.len(), "{machine}");
        for agent in agents {
            let thread = shown
                .iter()
                .find(|thread| thread["title"] == agent.title())
                .unwrap_or_else(|| panic!("{machine} shows {}", agent.title()));
            assert_eq!(thread["state"], state_of(*agent), "{machine}");
            assert_eq!(thread["detail"]["agent"], agent.name(), "{machine}");
            assert!(thread["detail"]["tool_calls"].as_i64().unwrap() >= 1, "{machine}");
            assert!(thread["detail"]["last_at"].is_string(), "{machine}");
        }
        let activity = &status["activity"];
        assert_eq!(activity["stale"], false, "{machine}");
        let mut native: Vec<&str> = activity["total"]["agents"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        native.sort();
        let mut expected: Vec<&str> = agents.iter().map(|agent| agent.name()).collect();
        expected.sort();
        assert_eq!(native, expected, "{machine}: the native activity names the same agents");
    }

    app.get("/")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("attention.summary.waiting", 2)
        .equals("attention.summary.working", 2)
        .equals("attention.summary.boxes_running", 4)
        .equals("attention.waiting.0.agent", "claude")
        .equals("attention.waiting.1.agent", "claude")
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_failed_t3_read_keeps_the_last_threads_stale_with_their_age_until_t3_answers_again(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let home = BoxHome::of("recovery", &Agent::ALL, true);
    let healthy = t3(json!(Agent::ALL.map(thread_of)));
    let answers: Answers = Arc::new(Mutex::new(BTreeMap::from([(
        record.machine.clone(),
        Some(healthy.clone()),
    )])));
    let _processes = running_boxes(&[(&record.machine, &home)], &answers);
    box_usage::sample().await?;

    app.tick("t3-attention").await?;
    let first = row(&app, &ada, &record.machine).await;
    assert_eq!(first["threads"]["stale"], false);
    let observed = first["threads"]["observed_at"].clone();

    // T3 stops answering for longer than a cached state lives.
    answers.lock().unwrap().insert(record.machine.clone(), None);
    for _ in 0..6 {
        app.travel(15.seconds());
        app.tick("t3-attention").await?;
    }
    let failed = row(&app, &ada, &record.machine).await;
    assert_eq!(failed["threads"]["stale"], true);
    assert_eq!(failed["threads"]["observed_at"], observed);
    assert_eq!(failed["threads"]["threads"].as_array().unwrap().len(), 3);
    assert_eq!(failed["threads"]["threads"][0]["detail"]["agent"], "claude");
    let page = app.get("/").with_cookies_from(&ada).await.assert_inertia();
    let page = page
        .equals("attention.summary.waiting", 0)
        .equals("attention.summary.working", 0)
        .equals("attention.summary.boxes_running", 0)
        .equals("attention.waiting", json!([]))
        .etc();

    answers.lock().unwrap().insert(record.machine.clone(), Some(healthy));
    app.tick("t3-attention").await?;
    let recovered = row(&app, &ada, &record.machine).await;
    assert_eq!(recovered["threads"]["stale"], false);
    assert_ne!(recovered["threads"]["observed_at"], observed);
    page.reload_only(&["attention"])
        .await
        .equals("attention.summary.waiting", 1)
        .equals("attention.summary.working", 1)
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn agents_run_without_t3_keep_their_native_activity_and_show_no_live_threads(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let home = BoxHome::of("direct", &Agent::ALL, false);
    let answers: Answers = Arc::new(Mutex::new(BTreeMap::from([(record.machine.clone(), None)])));
    let _processes = running_boxes(&[(&record.machine, &home)], &answers);
    box_usage::sample().await?;
    app.tick("t3-attention").await?;

    let status = row(&app, &ada, &record.machine).await;
    assert_eq!(
        status["threads"],
        json!({"observed_at": null, "stale": true, "threads": [], "t3": null})
    );
    assert_eq!(status["activity"]["stale"], false);
    for agent in Agent::ALL {
        assert!(
            status["activity"]["total"]["agents"][agent.name()]["input"]
                .as_i64()
                .unwrap()
                > 0,
            "{}",
            agent.name()
        );
    }

    Ok(())
}
