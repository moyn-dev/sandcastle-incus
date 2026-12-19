//! The Dashboard's T3 threads (#462): each Box's threads on its row status and the person's
//! waiting threads in the `attention` prop, read from what the `t3-attention` tick cached alone.

mod support;

use std::sync::{Arc, Mutex};

use app::models::BoxActivitySample;
use laravel::model::{row, update};
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Value, json};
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
        running_thread("run"),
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
            "asked_at": "2026-12-19T10:00:00Z", "detail": {"agent": "claude", "prompts": 1,
            "tool_calls": 3, "tool_errors": 1, "last_at": at,
            "last_tool": {"at": at, "name": "Read", "text": null, "failed": true}}})
    );
    assert_eq!(
        threads["threads"][1],
        json!({"title": "Thread run", "state": "working", "question": null, "asked_at": null, "detail": null})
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
async fn an_old_read_shows_stale_and_no_threads(app: Application) -> laravel::Result<()> {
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
    assert_eq!(status["threads"]["threads"], json!([]));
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
