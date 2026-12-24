//! The Dashboard's T3 threads (#462): each Box's threads on its row status and the person's
//! threads waiting for them in the `attention` prop, and the looping and stalled ones on the
//! Warnings page (#551), read from what the `t3-attention` tick and the activity sampler stored
//! alone.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use app::actions::box_usage;
use app::models::BoxActivitySample;
use laravel::http::client;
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
    let without_live = |thread: &Value| {
        let mut thread = thread.clone();
        for key in ["key", "live"] {
            assert!(thread.as_object_mut().unwrap().remove(key).is_some());
        }
        thread
    };
    assert_eq!(
        without_live(&threads["threads"][0]),
        json!({"direct": false, "title": "Deploy", "state": "waiting", "question": "Deploy to production?",
            "asked_at": "2026-12-19T10:00:00Z", "waits_on": {"subagents": 0, "commands": 0, "other": 0}, "detail": {"agent": "claude", "prompts": 1,
            "tool_calls": 3, "tool_errors": 1, "last_at": at,
            "last_tool": {"at": at, "name": "Read", "text": null, "failed": true}}})
    );
    assert_eq!(
        without_live(&threads["threads"][1]),
        json!({"direct": false, "title": "Thread run", "state": "working", "question": null, "asked_at": null, "waits_on": {"subagents": 1, "commands": 2, "other": 0}, "detail": null})
    );
    assert_eq!(threads["threads"][2]["state"], "settled");
    // The sample is from before the signals were stored: what it does not say is null.
    let unknown = json!({"context": null, "cost": null, "progress": null, "modes": null, "stale": false});
    for (n, health, phase) in [
        (
            0,
            json!({"state": "waiting", "since": "2026-12-19T10:00:00Z"}),
            json!({"kind": "waiting", "since": "2026-12-19T10:00:00Z"}),
        ),
        (1, json!({"state": "healthy"}), json!({"kind": "background"})),
        (2, Value::Null, Value::Null),
    ] {
        let mut expected = unknown.clone();
        expected["health"] = health;
        expected["phase"] = phase;
        assert_eq!(threads["threads"][n]["live"], expected);
    }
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
            json!({"waiting": 1, "looping": 0, "stalled": 0, "slow": 0, "healthy": 1, "working": 1, "boxes_running": 1,
                "tokens_last_hour": 1100, "cost_last_hour_usd": 0.0, "unpriced": 1}),
        )
        .equals(
            "attention.waiting",
            json!([{"box_id": one.box_id().to_string(), "machine": "ada-demo-1", "key": threads["threads"][0]["key"],
                "direct": false, "thread_title": "Deploy", "agent": "claude", "question": "Deploy to production?",
                "live": threads["threads"][0]["live"], "can_reach": true}]),
        )
        .missing("attention.needs_a_look")
        .missing("attention.large_context")
        .etc();
    let ran = processes.ran().len();
    page.reload_only(&["attention"])
        .await
        .equals("attention.summary.waiting", 1)
        .missing("boxes")
        .missing("counts")
        .etc();
    assert_eq!(processes.ran().len(), ran, "the poll of the attention runs no sc");
    // The failing pull request the row status cached is a warning, and neither the page, its poll
    // nor the count runs `sc`.
    app.tick("warnings").await?;
    let warnings = app.get("/warnings").with_cookies_from(&ada).await.assert_inertia();
    let warnings = warnings
        .component("Warnings")
        .equals("warnings.0.kind", "failing_pull")
        .equals("warnings.0.pull.number", 11)
        .equals("warnings.0.box_id", one.box_id().to_string())
        .missing("warnings.1")
        .etc();
    warnings
        .reload_only(&["warnings", "dismissed"])
        .await
        .equals("dismissed", 0)
        .etc();
    app.get("/warnings/count")
        .with_cookies_from(&ada)
        .await
        .assert_json(json!({"count": 1}));
    assert_eq!(
        processes.ran().len(),
        ran,
        "the Warnings page, its poll and the count run no sc"
    );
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
    let status = || async {
        app.get("/boxes/ada-demo-1/status")
            .with_cookies_from(&ada)
            .await
            .assert_ok()
            .json()
    };
    let shown = status().await;
    let versions = &shown["threads"]["t3"];
    assert_eq!(
        (&versions["running"], &versions["installed"]),
        (&json!("0.0.9"), &json!("0.0.10"))
    );
    assert_eq!(
        versions["update"],
        Value::Null,
        "no release known yet: no update offered"
    );

    // The update is the newest T3 the upstream refresh found (#574), not a pin of the Kitchen's.
    {
        let _npm = client::fake().with("registry.npmjs.org/-/package/t3/dist-tags", json!({"latest": "0.4.2"}));
        app::actions::box_changes::upstream::refresh().await?;
    }
    let shown = status().await;
    assert_eq!(shown["threads"]["t3"]["update"], "0.4.2");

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
        json!({"running": null, "installed": null, "update": null, "agents": []})
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_on_the_newest_t3_with_an_older_codex_offers_the_restart(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let read = t3(json!([running_thread("run")]));
    let answer: Answer = Arc::new(Mutex::new(format!(
        "{read}\nVersions: {}",
        json!({"running": "0.4.2", "installed": "0.4.2"})
    )));
    let _processes = sandcastle(&answer);
    {
        let _npm = client::fake().with("registry.npmjs.org/-/package/t3/dist-tags", json!({"latest": "0.4.2"}));
        app::actions::box_changes::upstream::refresh().await?;
    }
    let keep = |agents: Value| {
        let record = record.clone();
        async move {
            let state: app::actions::box_changes::state::BoxState = serde_json::from_value(json!({
                "tools": {"codex": "0.180.0", "npm:t3": "0.4.2"},
                "t3_running": "0.4.2",
                "t3_agents": agents,
            }))?;
            app::actions::box_changes::state::keep(&record, &state).await
        }
    };
    keep(json!({"codex": "0.174.0"})).await?;
    app.tick("t3-attention").await?;
    let status = || async {
        app.get("/boxes/ada-demo-1/status")
            .with_cookies_from(&ada)
            .await
            .assert_ok()
            .json()
    };
    let shown = status().await;
    assert_eq!(shown["threads"]["t3"]["update"], Value::Null, "T3 is the newest");
    assert_eq!(
        shown["threads"]["t3"]["agents"],
        json!([{"name": "Codex", "running": "0.174.0", "installed": "0.180.0"}])
    );

    // A T3 box.sh serve started keeps no agent CLI: nothing to offer.
    keep(json!({})).await?;
    assert_eq!(status().await["threads"]["t3"]["agents"], json!([]));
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

// --- health -------------------------------------------------------------------------------------

/// Stores a sample of the Box taken `minutes_ago` with these threads.
async fn sample_of(box_id: u64, minutes_ago: i64, threads: Value) -> laravel::Result<()> {
    let row = row!(BoxActivitySample {
        machine: "ada-demo-1",
        box_id: Some(box_id),
        sampled_at: Timestamp::from(laravel::now()) - SignedDuration::from_mins(minutes_ago),
        input_tokens: 0_i64,
        output_tokens: 0_i64,
        tool_calls: 0_i64,
        tool_errors: 0_i64,
        prompts: 0_i64,
        agents: "{}",
        last_prompt_at: None::<Timestamp>,
        last_prompt: None::<String>,
        last_tool_at: None::<Timestamp>,
        last_tool_kind: None::<String>,
        last_tool: None::<String>,
        last_tool_failed: false,
        models: "{}",
        threads: Some(threads.to_string()),
        tools: Some("{}".to_owned()),
        errors: Some("[]".to_owned()),
    });
    BoxActivitySample::insert(vec![row]).await?;
    Ok(())
}

fn minutes_ago(minutes: i64) -> String {
    (Timestamp::from(laravel::now()) - SignedDuration::from_mins(minutes)).to_string()
}

fn thread_with(agent: &str, signals: Value) -> Value {
    json!({"title": "Sampled", "agent": agent, "tool_calls": 1, "last_at": minutes_ago(1), "signals": signals})
}

/// Four threads that T3 says work, and what the sampler saw of each.
fn troubled() -> (String, Value) {
    let t3 = t3(json!(["loop", "still", "slow", "fine"].map(running_thread)));
    let samples = json!({
        "loop": thread_with("claudeAgent", json!({"working": true, "last_record_at": minutes_ago(1), "model": "claude-opus-5-5",
            "failures": {"count": 3, "hash": "h", "tool": "Bash", "text": "cargo test", "since": minutes_ago(9), "at": minutes_ago(1)},
            "commit_at": minutes_ago(40), "context_tokens": 250_000, "effort": "high", "permission_mode": "full-access", "plan_mode": false,
            "spent": {"claude-opus-5-5": [0, 0, 0, 0, 100_000]}, "last_hour": {"claude-opus-5-5": [0, 0, 0, 0, 200_000]}})),
        "still": thread_with("codex", json!({"working": true, "last_record_at": minutes_ago(18), "model_since": minutes_ago(18),
            "model": "gpt-5.5", "context_tokens": 136_000, "context_window": 272_000,
            "spent": {"gpt-5.5": [1, 0, 0, 0, 1]}, "last_hour": {"gpt-5.5": [1, 0, 0, 0, 1]}})),
        "slow": thread_with("claudeAgent", json!({"working": true, "last_record_at": minutes_ago(12), "model": "claude-opus-5-5",
            "running": {"at": minutes_ago(12), "tool": "Bash", "text": "mise run kitchen:test", "usual_seconds": 240.0},
            "spent": {}, "last_hour": {}})),
        "fine": thread_with("antigravity", json!({"working": true, "last_record_at": minutes_ago(1)})),
    });
    (t3, samples)
}

fn named<'a>(status: &'a Value, title: &str) -> &'a Value {
    status["threads"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["title"] == title)
        .unwrap_or_else(|| panic!("no thread {title}: {status}"))
}

#[laravel::test(app = simulated_app)]
async fn each_thread_says_what_is_wrong_with_it_and_those_that_need_a_person_come_first(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let (threads, samples) = troubled();
    sample_of(record.id, 0, samples).await?;
    let _processes = sandcastle(&Arc::new(Mutex::new(threads)));
    app.tick("t3-attention").await?;

    let status = row(&app, &ada, "ada-demo-1").await;
    let looping = &named(&status, "Thread loop")["live"];
    assert_eq!(looping["health"]["state"], "looping");
    assert_eq!(looping["health"]["times"], 3);
    assert_eq!(looping["health"]["text"], "cargo test");
    assert_eq!(looping["context"]["share"], 25);
    assert_eq!(looping["context"]["window"], 1_000_000);
    assert_eq!(looping["cost"], json!({"last_hour_usd": 4.0, "since_commit_usd": 2.0}));
    assert_eq!(looping["modes"]["effort"], "high");
    assert_eq!(looping["modes"]["permission"], "full-access");
    assert_eq!(looping["stale"], false);
    let still = &named(&status, "Thread still")["live"];
    assert_eq!(still["health"]["state"], "stalled");
    assert_eq!(still["phase"]["kind"], "model");
    assert_eq!(still["context"]["share"], 50, "the window Codex names");
    assert_eq!(still["cost"], json!({"last_hour_usd": null, "since_commit_usd": null}));
    let slow = &named(&status, "Thread slow")["live"];
    assert_eq!(slow["health"]["state"], "slow");
    assert_eq!(slow["health"]["usual_seconds"], 240);
    assert_eq!(
        slow["cost"]["since_commit_usd"], 0.0,
        "nothing since the commit is zero, not unknown"
    );
    let fine = &named(&status, "Thread fine")["live"];
    assert_eq!(fine["health"], json!({"state": "healthy"}));
    for unknown in ["context", "cost"] {
        assert_eq!(fine[unknown], Value::Null, "agy records no {unknown} here");
    }
    assert_eq!(fine["modes"]["effort"], Value::Null);

    app.get("/")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("attention.summary.looping", 1)
        .equals("attention.summary.stalled", 1)
        .equals("attention.summary.slow", 1)
        .equals("attention.summary.healthy", 1)
        .equals("attention.summary.working", 4)
        .equals("attention.summary.cost_last_hour_usd", 4.0)
        .equals("attention.summary.unpriced", 2)
        .equals("attention.waiting", json!([]))
        .etc();
    app.tick("warnings").await?;
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("warnings.0.kind", "looping")
        .equals("warnings.0.thread_title", "Thread loop")
        .equals("warnings.0.agent", "claude")
        .equals("warnings.0.live", looping.clone())
        .equals("warnings.0.since", looping["health"]["since"].clone())
        .equals("warnings.1.kind", "stalled")
        .equals("warnings.1.thread_title", "Thread still")
        .equals("warnings.1.live", still.clone())
        .missing("warnings.2")
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_old_sample_or_an_old_t3_read_keeps_the_last_health_stale_and_counts_nowhere(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let (threads, mut samples) = troubled();
    // Its last record was a minute before the sample, which is ten minutes old: not stalled then.
    samples["fine"]["signals"]["last_record_at"] = json!(minutes_ago(11));
    sample_of(record.id, 10, samples).await?;
    let _processes = sandcastle(&Arc::new(Mutex::new(threads)));
    app.tick("t3-attention").await?;

    let status = row(&app, &ada, "ada-demo-1").await;
    assert_eq!(status["threads"]["stale"], false, "T3 answered");
    let looping = &named(&status, "Thread loop")["live"];
    assert_eq!(
        (&looping["health"]["state"], &looping["stale"]),
        (&json!("looping"), &json!(true))
    );
    let fine = &named(&status, "Thread fine")["live"];
    assert_eq!(
        (&fine["health"]["state"], &fine["stale"]),
        (&json!("healthy"), &json!(true))
    );
    app.get("/")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("attention.summary.looping", 0)
        .equals("attention.summary.cost_last_hour_usd", 0.0)
        .equals("attention.summary.working", 4)
        .etc();
    let no_warnings = || async {
        app.get("/warnings")
            .with_cookies_from(&ada)
            .await
            .assert_inertia()
            .equals("warnings", json!([]))
            .etc();
    };
    app.tick("warnings").await?;
    no_warnings().await;

    sample_of(record.id, 0, troubled().1).await?;
    app.travel(46.seconds());
    let status = row(&app, &ada, "ada-demo-1").await;
    assert_eq!(
        named(&status, "Thread loop")["live"]["stale"],
        true,
        "T3 did not answer lately"
    );
    app.get("/")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("attention.summary.working", 0)
        .etc();
    app.tick("warnings").await?;
    no_warnings().await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_session_run_without_t3_shows_its_health_while_t3_does_not_answer(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let session = |title: &str, last: i64, signals: Value| {
        let mut thread = thread_with("claude", signals);
        thread["title"] = json!(title);
        thread["direct"] = json!(true);
        thread["signals"]["last_record_at"] = json!(minutes_ago(last));
        thread
    };
    sample_of(
        record.id,
        0,
        json!({
            "s-stalled": session("Stalled", 15, json!({"working": true})),
            "s-asks": session("Asks", 5, json!({"working": true, "asking": true})),
            "s-done": session("Done", 30, json!({"working": false})),
            "s-over": session("Killed long ago", 121, json!({"working": true})),
        }),
    )
    .await?;
    let answers: Answers = Arc::new(Mutex::new(BTreeMap::from([(record.machine.clone(), None)])));
    let home = BoxHome::of("no-t3", &[], false);
    let processes = running_boxes(&[(&record.machine, &home)], &answers);
    app.tick("t3-attention").await?;
    let read = connects(&processes);

    let status = row(&app, &ada, "ada-demo-1").await;
    assert_eq!(status["threads"]["stale"], true, "T3 itself never answered");
    let shown: Vec<_> = status["threads"]["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| {
            assert_eq!(
                (&thread["direct"], &thread["live"]["stale"]),
                (&json!(true), &json!(false))
            );
            (thread["title"].as_str().unwrap(), thread["state"].as_str().unwrap())
        })
        .collect();
    assert_eq!(
        shown,
        [("Asks", "waiting"), ("Stalled", "working"), ("Done", "settled")]
    );
    assert_eq!(named(&status, "Done")["live"]["health"], Value::Null);

    app.get("/")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("attention.summary.waiting", 1)
        .equals("attention.summary.stalled", 1)
        .equals("attention.summary.boxes_running", 0)
        .equals("attention.waiting.0.thread_title", "Asks")
        .equals("attention.waiting.0.question", Value::Null)
        .missing("attention.waiting.1")
        .etc();
    app.tick("warnings").await?;
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("warnings.0.kind", "stalled")
        .equals("warnings.0.thread_title", "Stalled")
        .equals("warnings.0.direct", true)
        .missing("warnings.1")
        .etc();
    assert_eq!(connects(&processes), read, "no page or status reaches the Box");

    Ok(())
}
