//! The T3 threads that wait for a person (#462): the background tick that reads every Box's T3
//! into the cache, and the Dashboard, which reads only that cache.

mod support;

use app::actions::attention::{self, State};
use app::actions::t3::ThreadState;
use app::models::BoxRecord;
use laravel::process::{self, ProcessFake};
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const SECRET_VALUE: &str = "correct horse battery staple";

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

fn reads_t3(machine: &str) -> String {
    format!("sc connect -q */{machine} -- *bash -s*")
}

fn asking(id: &str, title: &str, request: &str) -> Value {
    json!({"id": id, "title": title, "status": "running", "since": "2026-12-19T10:00:00Z",
        "pendingRuntimeRequest": {"kind": "user_input"}, "request": request})
}

fn running_thread(id: &str) -> Value {
    json!({"id": id, "title": format!("Thread {id}"), "status": "running"})
}

async fn record(machine: &str) -> laravel::Result<BoxRecord> {
    Ok(BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .expect("recorded"))
}

async fn snapshot(machine: &str) -> laravel::Result<Option<State>> {
    attention::cached(&record(machine).await?).await
}

fn connects(processes: &ProcessFake) -> usize {
    processes
        .ran()
        .iter()
        .filter(|run| run.command().starts_with("sc connect"))
        .count()
}

#[laravel::test(app = simulated_app)]
async fn the_tick_keeps_every_boxs_threads_redacted(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    for n in 1..=5 {
        launched_box("ada", "demo", n).await?;
    }
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/demo"),
        &app::actions::launch::SecretName::parse("DEPLOY_PHRASE").unwrap(),
        SECRET_VALUE,
        &user("ada").await?,
    )
    .await?;
    let processes = process::fake()
        .with(
            "sc ls --json *",
            listing(&["ada-demo-1", "ada-demo-2", "ada-demo-4"], &["ada-demo-3"]),
        )
        .with(
            &reads_t3("ada-demo-1"),
            t3(json!([
                asking("ask", &format!("Deploy {SECRET_VALUE}"), &format!("Use {SECRET_VALUE}?")),
                {"id": "plan", "title": "Plan", "status": "completed", "hasActionableProposedPlan": true},
                running_thread("run"),
                {"id": "done", "title": "Done", "status": "idle"},
            ])),
        )
        .with(&reads_t3("ada-demo-2"), t3(json!([running_thread("busy")])))
        .with(
            &reads_t3("ada-demo-4"),
            process::result().error_output("the Box did not answer\n").exit_code(1),
        )
        .prevent_stray_processes();

    app.tick("t3-attention").await?;

    assert_eq!(connects(&processes), 3, "one T3 read per running Box");
    let Some(State::Running(one)) = snapshot("ada-demo-1").await? else {
        panic!("a running Box's snapshot")
    };
    let states: Vec<_> = one.threads.iter().map(|thread| &thread.state).collect();
    assert_eq!(
        states,
        [
            &ThreadState::Waiting,
            &ThreadState::Waiting,
            &ThreadState::Working,
            &ThreadState::Settled
        ]
    );
    assert_eq!(one.threads[0].id, "ask");
    assert_eq!(one.threads[0].title, "Deploy [secret]");
    assert_eq!(one.threads[0].asks.as_deref(), Some("Use [secret]?"));
    assert_eq!(one.threads[2].asks, None);
    let stored = serde_json::to_string(&one).unwrap();
    assert!(!stored.contains(SECRET_VALUE), "{stored}");
    assert!(matches!(snapshot("ada-demo-2").await?, Some(State::Running(_))));
    assert!(matches!(snapshot("ada-demo-3").await?, Some(State::Stopped)));
    assert!(matches!(snapshot("ada-demo-4").await?, Some(State::Unknown(None))));
    assert!(matches!(snapshot("ada-demo-5").await?, Some(State::Unknown(None))));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_tick_without_a_listing_writes_nothing(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("ada")).await;
    launched_box("ada", "demo", 1).await?;
    let processes = process::fake()
        .with("sc ls --json *", process::result().exit_code(1))
        .prevent_stray_processes();

    app.tick("t3-attention").await?;

    assert_eq!(connects(&processes), 0);
    assert!(snapshot("ada-demo-1").await?.is_none());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_tick_without_boxes_asks_sandcastle_nothing(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();

    app.tick("t3-attention").await?;

    assert!(processes.ran().is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_tick_does_not_reach_a_box_that_is_being_stopped(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    app::actions::jobs::start(
        app::models::JobKind::Stop,
        &record.name()?,
        "moyn-dev",
        "demo",
        &user("ada").await?,
        record.audience(),
    )
    .await?;
    let processes = process::fake()
        .with("sc ls --json *", listing(&["ada-demo-1"], &[]))
        .prevent_stray_processes();

    app.tick("t3-attention").await?;

    assert_eq!(connects(&processes), 0, "`sc connect` would start the Box again");
    assert!(snapshot("ada-demo-1").await?.is_none());

    Ok(())
}
