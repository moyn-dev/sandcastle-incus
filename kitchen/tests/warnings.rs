//! The Warnings page and the navigation's count (#551): the looping and stalled threads of the
//! person's own Boxes, read from what the `t3-attention` tick and the activity sampler stored
//! alone, and dismissals that cover one occurrence.

mod support;

use std::sync::{Arc, Mutex};

use app::models::{BoxActivitySample, WarningDismissal};
use laravel::model::row;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Value, json};
use support::cli::*;

type Answer = Arc<Mutex<String>>;

fn t3(threads: Value) -> String {
    format!("Pairings: []\nDevices: []\nThreads: {}", json!({ "threads": threads }))
}

/// `sc ls` lists `ada-demo-1` and `bob-demo-1` running; their T3 answers what `answer` holds.
fn sandcastle(answer: &Answer) -> ProcessFake {
    let entries: Vec<Value> = ["ada-demo-1", "bob-demo-1"]
        .iter()
        .map(|name| json!({"name": name, "kind": "machine", "state": "running"}))
        .collect();
    let answer = answer.clone();
    process::fake()
        .with(
            "sc ls --json *",
            json!({"listings": [{"path": PROJECT, "entries": entries}]}).to_string(),
        )
        .with("sc connect -q */*-demo-1 -- *bash -s*", move |_: &Invocation| {
            process::result().output(answer.lock().unwrap().clone())
        })
        .prevent_stray_processes()
}

fn minutes_ago(minutes: i64) -> String {
    (Timestamp::from(laravel::now()) - SignedDuration::from_mins(minutes)).to_string()
}

/// T3 says both threads work; `loop` is the title of the first.
fn threads(loop_title: &str) -> String {
    t3(json!([
        {"id": "loop", "title": loop_title, "status": "running"},
        {"id": "still", "title": "Thread still", "status": "running"},
    ]))
}

/// What the sampler saw now: `loop` fails the same way since nine minutes ago (or works well when
/// not `looping`), and `still` has written nothing for 18 minutes.
async fn sampled(box_id: u64, machine: &str, looping: bool) -> laravel::Result<()> {
    let failures = json!({"count": 3, "hash": "h", "tool": "Bash", "text": "cargo test",
        "since": "2026-12-23T09:51:00Z", "at": minutes_ago(1)});
    let mut loop_signals = json!({"working": true, "last_record_at": minutes_ago(1)});
    if looping {
        loop_signals["failures"] = failures;
    }
    let threads = json!({
        "loop": {"title": "Sampled", "agent": "claudeAgent", "tool_calls": 1, "last_at": minutes_ago(1),
            "signals": loop_signals},
        "still": {"title": "Sampled", "agent": "codex", "tool_calls": 1, "last_at": minutes_ago(18),
            "signals": {"working": true, "last_record_at": minutes_ago(18), "model_since": minutes_ago(18)}},
    });
    BoxActivitySample::insert(vec![row!(BoxActivitySample {
        machine: machine,
        box_id: Some(box_id),
        sampled_at: Timestamp::from(laravel::now()),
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
    })])
    .await?;
    Ok(())
}

async fn count(app: &Application, person: &TestResponse) -> Value {
    app.get("/warnings/count")
        .with_cookies_from(person)
        .await
        .assert_ok()
        .json()["count"]
        .clone()
}

async fn keys(app: &Application, person: &TestResponse) -> Vec<String> {
    let page = app.get("/warnings").with_cookies_from(person).await;
    let page = page.assert_inertia();
    page.component("Warnings").etc();
    page.prop("warnings")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|warning| warning["key"].as_str().unwrap().to_owned())
        .collect()
}

async fn dismiss(app: &Application, person: &TestResponse, keys: &[&str]) {
    app.post("/warnings/dismissals")
        .with_cookies_from(person)
        .json(json!({ "keys": keys }))
        .await
        .assert_redirect_to("/warnings");
}

#[laravel::test(app = simulated_app)]
async fn without_a_warning_the_page_says_so_and_the_count_is_zero(app: Application) -> laravel::Result<()> {
    app.get("/")
        .await
        .assert_inertia()
        .component("Home")
        .equals("warnings_count", Value::Null)
        .etc();
    app.get("/warnings").await.assert_redirect();

    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(
        json!([{"id": "run", "title": "Run", "status": "running"}]),
    )));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .component("Warnings")
        .equals("warnings", json!([]))
        .equals("dismissed", 0)
        .equals("warnings_count", 0)
        .etc();
    assert_eq!(count(&app, &ada).await, 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_person_dismisses_one_or_all_for_themselves_alone_and_it_stays_dismissed(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let bob = sign_in(&app, &Person::new("bob").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    let read = processes.ran().len();

    let page = app.get("/warnings").with_cookies_from(&ada).await;
    page.assert_inertia()
        .equals("warnings.0.kind", "looping")
        .equals("warnings.0.box_id", record.box_id().to_string())
        .equals("warnings.0.machine", "ada-demo-1")
        .equals("warnings.0.agent", "claude")
        .equals("warnings.0.since", "2026-12-23T09:51:00Z")
        .equals("warnings.0.can_reach", true)
        .equals("warnings.1.kind", "stalled")
        .equals("warnings.1.thread_title", "Thread still")
        .equals("warnings.1.agent", "codex")
        .missing("warnings.2")
        .equals("warnings_count", 2)
        .etc();
    let shown = keys(&app, &ada).await;
    assert!(shown[0].starts_with(&format!("looping:{}:", record.id)), "{shown:?}");
    assert_eq!(count(&app, &ada).await, 2);
    // Another person sees no warning of ada's Box, and cannot dismiss one for her.
    assert_eq!(keys(&app, &bob).await, Vec::<String>::new());
    assert_eq!(count(&app, &bob).await, 0);
    dismiss(&app, &bob, &[&shown[0]]).await;
    assert_eq!(WarningDismissal::query().count().await?, 0);

    dismiss(&app, &ada, &[&shown[0], "looping:999:made-up"]).await;
    assert_eq!(
        WarningDismissal::query().count().await?,
        1,
        "a key that is no warning of hers is left out"
    );
    // A fresh request reads the dismissal from the database.
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("warnings.0.kind", "stalled")
        .missing("warnings.1")
        .equals("dismissed", 1)
        .equals("warnings_count", 1)
        .etc();
    app.get("/jobs")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("warnings_count", 1)
        .etc();

    // Dismiss all is the Kitchen's: it takes every warning she has now, however many.
    app.post("/warnings/dismissals")
        .with_cookies_from(&ada)
        .json(json!({ "all": true }))
        .await
        .assert_redirect_to("/warnings");
    assert_eq!(count(&app, &ada).await, 0);
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("warnings", json!([]))
        .equals("dismissed", 2)
        .etc();

    app.delete("/warnings/dismissals")
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to("/warnings");
    assert_eq!(count(&app, &ada).await, 2, "shown again");
    app.tick("warnings-sweep").await?;
    assert_eq!(
        processes.ran().len(),
        read,
        "no page, count, dismissal or sweep reaches a Box"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_condition_that_clears_and_comes_back_is_a_new_warning_and_a_box_that_does_not_answer_clears_nothing(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    let looping = keys(&app, &ada).await.remove(0);
    dismiss(&app, &ada, &[&looping]).await;
    assert_eq!(count(&app, &ada).await, 1);

    // T3's read is old: nothing is listed, and the sweep keeps the dismissal.
    app.travel(46.seconds());
    sampled(record.id, &record.machine, false).await?;
    assert_eq!(count(&app, &ada).await, 0);
    app.tick("warnings-sweep").await?;
    assert_eq!(WarningDismissal::query().count().await?, 1);

    // T3 answers again and the thread still loops: still dismissed.
    sampled(record.id, &record.machine, true).await?;
    app.tick("t3-attention").await?;
    app.tick("warnings-sweep").await?;
    assert_eq!(keys(&app, &ada).await.len(), 1, "the stalled thread alone");

    // The loop ends while the Box answers: the sweep forgets the dismissal.
    app.travel(1.seconds());
    sampled(record.id, &record.machine, false).await?;
    app.tick("t3-attention").await?;
    app.tick("warnings-sweep").await?;
    assert_eq!(WarningDismissal::query().count().await?, 0);

    // It loops again: a new warning, counted once the count kept for ten seconds is gone.
    app.travel(11.seconds());
    sampled(record.id, &record.machine, true).await?;
    assert_eq!(count(&app, &ada).await, 2);
    assert!(keys(&app, &ada).await.contains(&looping));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_warning_shows_the_threads_title_redacted(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Use ghp_0123456789abcdefghijABCDEFGHIJ0123 now")));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;

    let page = app.get("/warnings").with_cookies_from(&ada).await;
    page.assert_dont_see("ghp_0123456789abcdefghijABCDEFGHIJ0123");
    page.assert_inertia()
        .equals("warnings.0.thread_title", "Use [secret] now")
        .etc();

    Ok(())
}

/// `sc ls` lists ada's Boxes 1 and 2 of `moyn-dev/demo` running, whose T3 has no thread.
fn two_boxes() -> ProcessFake {
    let entries: Vec<Value> = ["ada-demo-1", "ada-demo-2"]
        .iter()
        .map(|name| json!({"name": name, "kind": "machine", "state": "running"}))
        .collect();
    process::fake()
        .with(
            "sc ls --json *",
            json!({"listings": [{"path": PROJECT, "entries": entries}]}).to_string(),
        )
        .with("sc connect -q */ada-demo-* -- *bash -s*", t3(json!([])))
        .prevent_stray_processes()
}

/// Ada works on issues 1 and 2; pull request 5 comes from `issues/1`, and its checks fail when
/// `failing`.
fn ada_with_pull(failing: bool) -> Person {
    let ada = Person::new("ada")
        .writes("moyn-dev/demo")
        .issues("moyn-dev/demo#1,moyn-dev/demo#2")
        .with("heads", "moyn-dev/demo#5=issues/1");
    if failing {
        ada.with("failing", "moyn-dev/demo#5")
    } else {
        ada
    }
}

/// A pull request's warning follows GitHub with no Dashboard open: the background asks about each
/// running Box with its launcher's token. Its dismissal is no one Box's, so deleting one of two
/// Boxes that list it keeps it, and it goes once the checks pass (#551).
#[laravel::test(app = simulated_app)]
async fn a_failing_pull_request_is_a_warning_without_the_dashboard_and_its_dismissal_outlives_one_of_its_boxes(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, _) = launched_box("ada", "demo", 1).await?;
    let (second, _) = launched_box("ada", "demo", 2).await?;
    // Another Box on the same branch: both statuses name pull request 5.
    laravel::db::query!("UPDATE boxes SET branch = 'issues/1' WHERE id = {second.id}")
        .update()
        .await?;
    let _processes = two_boxes();
    app.tick("t3-attention").await?;
    assert_eq!(count(&app, &ada).await, 0, "GitHub was not asked yet");

    app.tick("pull-statuses").await?;
    app.travel(11.seconds());
    let shown = keys(&app, &ada).await;
    assert_eq!(
        shown.len(),
        1,
        "one warning for the pull request of both Boxes: {shown:?}"
    );
    assert!(shown[0].starts_with("pull:"), "{shown:?}");
    assert_eq!(count(&app, &ada).await, 1);
    dismiss(&app, &ada, &[&shown[0]]).await;
    assert_eq!(count(&app, &ada).await, 0);
    let dismissal = WarningDismissal::query().first().await?.expect("dismissed");
    assert_eq!(dismissal.box_id, None);

    // Deleting one of its Boxes keeps the dismissal: the other still lists it failing.
    laravel::db::query!("DELETE FROM boxes WHERE id = {first.id}")
        .update()
        .await?;
    app.tick("warnings-sweep").await?;
    assert_eq!(WarningDismissal::query().count().await?, 1);
    app.travel(11.seconds());
    assert_eq!(count(&app, &ada).await, 0, "still dismissed");

    // The checks pass: the background reads it with her newest sign-in, and the sweep forgets it.
    sign_in(&app, &ada_with_pull(false)).await;
    app.travel(11.minutes());
    app.tick("t3-attention").await?;
    app.tick("pull-statuses").await?;
    app.tick("warnings-sweep").await?;
    assert_eq!(WarningDismissal::query().count().await?, 0);

    // They fail again: a new warning.
    sign_in(&app, &ada_with_pull(true)).await;
    app.travel(11.minutes());
    app.tick("t3-attention").await?;
    app.tick("pull-statuses").await?;
    assert_eq!(count(&app, &ada).await, 1);

    Ok(())
}
