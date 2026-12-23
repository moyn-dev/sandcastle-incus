//! The Warnings page and the navigation's count (#551). Each warning is a stored occurrence that
//! the background tick `warnings` alone opens and closes, from what the `t3-attention` tick, the
//! activity sampler and the pull request status stored; a dismissal covers that occurrence. The
//! tests run the ticks themselves, as `src/testing.rs` turns them off.

mod support;

use std::sync::{Arc, Mutex};

use app::actions::{pull_status, warnings};
use app::models::{BoxActivitySample, BoxRecord, User, Warning};
use laravel::cache;
use laravel::http::client;
use laravel::model::{create, row};
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Value, json};
use support::cli::*;
use support::github_app::{BOX_TOKEN, MINT_PATH, granted, installed, minted};

type Answer = Arc<Mutex<String>>;
/// The Machines `sc ls` lists, with their state.
type Fleet = Arc<Mutex<Vec<(String, &'static str)>>>;

fn t3(threads: Value) -> String {
    format!("Pairings: []\nDevices: []\nThreads: {}", json!({ "threads": threads }))
}

fn fleet(machines: &[&str]) -> Fleet {
    Arc::new(Mutex::new(
        machines.iter().map(|name| ((*name).to_owned(), "running")).collect(),
    ))
}

/// `sc ls` lists the fleet; the T3 of a running Box answers what `answer` holds.
fn sandcastle_of(fleet: &Fleet, answer: &Answer) -> ProcessFake {
    let listed = fleet.clone();
    let answer = answer.clone();
    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let entries: Vec<Value> = listed
                .lock()
                .unwrap()
                .iter()
                .map(|(name, state)| json!({"name": name, "kind": "machine", "state": state}))
                .collect();
            process::result().output(json!({"listings": [{"path": PROJECT, "entries": entries}]}).to_string())
        })
        .with("sc connect -q */* -- *bash -s*", move |_: &Invocation| {
            process::result().output(answer.lock().unwrap().clone())
        })
        .prevent_stray_processes()
}

/// `sc ls` lists `ada-demo-1` and `bob-demo-1` running; their T3 answers what `answer` holds.
fn sandcastle(answer: &Answer) -> ProcessFake {
    sandcastle_of(&fleet(&["ada-demo-1", "bob-demo-1"]), answer)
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

/// What the sampler saw now: `loop` fails the same way since `since` (or works well when not
/// `looping`), and `still` has written nothing for 18 minutes.
async fn sampled_since(box_id: u64, machine: &str, looping: bool, since: &str) -> laravel::Result<()> {
    let failures = json!({"count": 3, "hash": "h", "tool": "Bash", "text": "cargo test",
        "since": since, "at": minutes_ago(1)});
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

async fn sampled(box_id: u64, machine: &str, looping: bool) -> laravel::Result<()> {
    sampled_since(box_id, machine, looping, "2026-12-23T09:51:00Z").await
}

async fn count(app: &Application, person: &TestResponse) -> Value {
    app.get("/warnings/count")
        .with_cookies_from(person)
        .await
        .assert_ok()
        .json()["count"]
        .clone()
}

/// The page's warnings, as `(id, kind)`.
async fn listed(app: &Application, person: &TestResponse) -> Vec<(u64, String)> {
    let page = app.get("/warnings").with_cookies_from(person).await;
    let page = page.assert_inertia();
    page.component("Warnings").etc();
    page.prop("warnings")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|warning| {
            (
                warning["id"].as_u64().unwrap(),
                warning["kind"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

async fn ids(app: &Application, person: &TestResponse) -> Vec<u64> {
    listed(app, person).await.into_iter().map(|(id, _)| id).collect()
}

async fn dismiss(app: &Application, person: &TestResponse, id: u64) -> TestResponse {
    app.post("/warnings/dismissals")
        .with_cookies_from(person)
        .json(json!({ "warning": id }))
        .await
}

async fn open_rows() -> laravel::Result<Vec<Warning>> {
    Warning::query().filter(Warning::closed_at.is_null()).get().await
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
    app.tick("warnings").await?;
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
    assert_eq!(Warning::query().count().await?, 0);

    Ok(())
}

/// Review (h): the count is a count of rows, so a dismissal, Show them again and a new warning
/// show in the very next count, with no cache to miss or to race.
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
    assert_eq!(
        count(&app, &ada).await,
        0,
        "nothing is a warning before the tick writes it"
    );
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 2, "counted at once");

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
    let shown = ids(&app, &ada).await;

    // Another person sees no warning of ada's Box, and cannot dismiss one for her.
    assert_eq!(ids(&app, &bob).await, Vec::<u64>::new());
    assert_eq!(count(&app, &bob).await, 0);
    dismiss(&app, &bob, shown[0]).await.assert_not_found();
    assert_eq!(count(&app, &ada).await, 2);
    app.post("/warnings/dismissals")
        .with_cookies_from(&ada)
        .json(json!({}))
        .await
        .assert_status(422);

    dismiss(&app, &ada, shown[0]).await.assert_redirect_to("/warnings");
    assert_eq!(count(&app, &ada).await, 1, "dropped at once");
    // A fresh request reads the dismissal from the database, as after a restart.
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
    app.tick("warnings").await?;
    assert_eq!(
        count(&app, &ada).await,
        1,
        "the tick keeps the dismissal of a warning that holds"
    );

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
    assert_eq!(count(&app, &ada).await, 2, "shown again at once");
    app.tick("warnings").await?;
    assert_eq!(
        processes.ran().len(),
        read,
        "no page, count, dismissal or run of the tick reaches a Box"
    );

    Ok(())
}

/// A condition that clears while its Box answers ends its occurrence, and when it comes back it is
/// a new warning. A Box that stops answering closes nothing: its warnings leave the count, and
/// come back with their dismissal once it answers again.
#[laravel::test(app = simulated_app)]
async fn a_condition_that_clears_and_comes_back_is_new_and_a_box_that_does_not_answer_keeps_its_dismissals(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    let looping = ids(&app, &ada).await[0];
    dismiss(&app, &ada, looping).await.assert_redirect_to("/warnings");
    assert_eq!(count(&app, &ada).await, 1, "the stalled thread");

    // T3's read gets old and the loop ends meanwhile: nothing is closed, and after a while the
    // warnings leave the count.
    app.travel(46.seconds());
    sampled(record.id, &record.machine, false).await?;
    app.tick("warnings").await?;
    assert_eq!(open_rows().await?.len(), 2, "a Box that does not answer closes nothing");
    app.travel(3.minutes());
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 0, "not seen lately");
    assert_eq!(ids(&app, &ada).await, Vec::<u64>::new());

    // T3 answers again and the thread still loops: the same occurrence, still dismissed.
    sampled(record.id, &record.machine, true).await?;
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 1, "the stalled thread is back");
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("dismissed", 1)
        .etc();

    // The loop ends while the Box answers: its occurrence ends.
    app.travel(1.seconds());
    sampled(record.id, &record.machine, false).await?;
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    let closed = Warning::find(looping).await?.expect("kept");
    assert!(closed.closed_at.is_some() && closed.dismissed_at.is_some());
    dismiss(&app, &ada, looping).await.assert_not_found();

    // It loops again: a new warning.
    sampled_since(record.id, &record.machine, true, "2026-12-23T10:30:00Z").await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 2);
    assert!(!ids(&app, &ada).await.contains(&looping));

    Ok(())
}

/// A health whose `since` changes between two runs of the tick is another occurrence, even when
/// no run saw it clear; a Box whose record is deleted takes its warnings along.
#[laravel::test(app = simulated_app)]
async fn a_loop_that_starts_again_unseen_is_new_and_a_deleted_box_takes_its_warnings(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    let looping = ids(&app, &ada).await[0];
    dismiss(&app, &ada, looping).await.assert_redirect_to("/warnings");

    sampled_since(record.id, &record.machine, true, "2026-12-23T10:30:00Z").await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 2);

    record.delete().await?;
    assert_eq!(Warning::query().count().await?, 0);
    assert_eq!(count(&app, &ada).await, 0);

    Ok(())
}

/// Review (c): the writer judges every freshness of one run by its one `now`, so a run cannot see
/// a snapshot as fresh in one place and old in another.
#[laravel::test(app = simulated_app)]
async fn the_writer_judges_every_freshness_by_its_one_now(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    let read_at = Timestamp::from(laravel::now());
    warnings::write(read_at).await?;
    let looping = ids(&app, &ada).await[0];
    dismiss(&app, &ada, looping).await.assert_redirect_to("/warnings");
    sampled(record.id, &record.machine, false).await?;

    // As of 46 seconds after T3's read, the read is old: nothing closes, whatever the clock says.
    warnings::write(read_at + 46.seconds()).await?;
    assert!(Warning::find(looping).await?.unwrap().closed_at.is_none());

    // The clock is past it, but a run as of 10 seconds after the read finds it fresh everywhere.
    app.travel(50.seconds());
    warnings::write(read_at + 10.seconds()).await?;
    assert!(Warning::find(looping).await?.unwrap().closed_at.is_some());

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
    app.tick("warnings").await?;

    let page = app.get("/warnings").with_cookies_from(&ada).await;
    page.assert_dont_see("ghp_0123456789abcdefghijABCDEFGHIJ0123");
    page.assert_inertia()
        .equals("warnings.0.thread_title", "Use [secret] now")
        .etc();
    assert!(
        !Warning::query()
            .get()
            .await?
            .iter()
            .any(|row| row.subject.contains("ghp_") || row.marker.as_deref().is_some_and(|m| m.contains("ghp_"))),
        "a row stores keys, never a title"
    );

    Ok(())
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

/// Ada's Boxes 1 and 2 of `moyn-dev/demo`, both on `issues/1`, so both statuses name pull
/// request 5.
async fn two_boxes_on_one_branch() -> laravel::Result<(BoxRecord, BoxRecord)> {
    let (first, _) = launched_box("ada", "demo", 1).await?;
    let (second, _) = launched_box("ada", "demo", 2).await?;
    laravel::db::query!("UPDATE boxes SET branch = 'issues/1' WHERE id = {second.id}")
        .update()
        .await?;

    Ok((first, second))
}

/// Time for the checks GitHub gave to be asked again (they are kept 10 minutes), then one round
/// of each tick.
async fn next_round(app: &Application) -> laravel::Result<()> {
    app.travel(11.minutes());
    app.tick("t3-attention").await?;
    app.tick("pull-statuses").await?;
    app.tick("warnings").await
}

/// A pull request's warning follows GitHub with no Dashboard open, one per pull request across
/// the person's Boxes. Its occurrence is no one Box's, so deleting one of two Boxes that list it
/// keeps it, and it ends once a fresh status says the checks pass.
#[laravel::test(app = simulated_app)]
async fn a_failing_pull_request_is_a_warning_without_the_dashboard_and_outlives_one_of_its_boxes(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, _) = two_boxes_on_one_branch().await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1", "ada-demo-2"]), &answer);
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 0, "GitHub was not asked yet");

    app.tick("pull-statuses").await?;
    app.tick("warnings").await?;
    let shown = listed(&app, &ada).await;
    assert_eq!(
        shown.len(),
        1,
        "one warning for the pull request of both Boxes: {shown:?}"
    );
    assert_eq!(shown[0].1, "failing_pull");
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("warnings.0.pull.number", 5)
        .equals("warnings.0.can_reach", true)
        .etc();
    dismiss(&app, &ada, shown[0].0).await.assert_redirect_to("/warnings");
    assert_eq!(count(&app, &ada).await, 0);
    assert_eq!(Warning::find(shown[0].0).await?.unwrap().box_id, None);

    // Deleting one of its Boxes keeps it: the other still lists it failing.
    first.delete().await?;
    next_round(&app).await?;
    assert_eq!(open_rows().await?.len(), 1);
    assert_eq!(count(&app, &ada).await, 0, "still dismissed");

    // The checks pass: the occurrence ends.
    sign_in(&app, &ada_with_pull(false)).await;
    next_round(&app).await?;
    assert_eq!(open_rows().await?.len(), 0);

    // They fail again: a new warning.
    sign_in(&app, &ada_with_pull(true)).await;
    next_round(&app).await?;
    assert_eq!(count(&app, &ada).await, 1);

    Ok(())
}

/// Review (f): a check run again on the same commit that passes and then fails is two
/// occurrences, since the tick sees each refresh. A pass and a fail within one refresh are one.
#[laravel::test(app = simulated_app)]
async fn checks_that_pass_and_fail_again_on_the_same_commit_are_a_new_warning(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    next_round(&app).await?;
    let first = ids(&app, &ada).await;
    assert_eq!(first.len(), 1);
    dismiss(&app, &ada, first[0]).await.assert_redirect_to("/warnings");
    let sha = Warning::find(first[0]).await?.unwrap().marker;

    sign_in(&app, &ada_with_pull(false)).await;
    next_round(&app).await?;
    sign_in(&app, &ada_with_pull(true)).await;
    next_round(&app).await?;

    let again = ids(&app, &ada).await;
    assert_eq!(again.len(), 1, "counted, not dismissed");
    assert_ne!(again, first);
    assert_eq!(Warning::find(again[0]).await?.unwrap().marker, sha, "the same commit");

    Ok(())
}

/// Review (e): a stopped Box's old status does not keep a pull request failing once a running
/// Box's fresh status says it passes; and a status that expires while GitHub is not asked closes
/// nothing, so the dismissal is there when the status comes back.
#[laravel::test(app = simulated_app)]
async fn a_stopped_boxs_old_status_pins_nothing_and_an_expired_one_erases_no_dismissal(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, second) = two_boxes_on_one_branch().await?;
    let machines = fleet(&["ada-demo-1", "ada-demo-2"]);
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&machines, &answer);
    next_round(&app).await?;
    let failing = ids(&app, &ada).await[0];
    dismiss(&app, &ada, failing).await.assert_redirect_to("/warnings");

    // Box 1 stops with its status saying failing; Box 2 runs and sees the checks pass.
    machines.lock().unwrap()[0].1 = "stopped";
    sign_in(&app, &ada_with_pull(false)).await;
    next_round(&app).await?;
    assert!(
        pull_status::cached(&first).await?.unwrap().pulls[0].checks == pull_status::Checks::Failing,
        "the stopped Box's status is as it was"
    );
    assert!(Warning::find(failing).await?.unwrap().closed_at.is_some());

    // Failing again, dismissed; then both stop and every status expires.
    sign_in(&app, &ada_with_pull(true)).await;
    next_round(&app).await?;
    let again = ids(&app, &ada).await[0];
    dismiss(&app, &ada, again).await.assert_redirect_to("/warnings");
    machines.lock().unwrap()[1].1 = "stopped";
    next_round(&app).await?;
    let store = cache::store("database")?;
    for record in [&first, &second] {
        store
            .forget(&format!("box-status:{}:{}", record.machine, record.target()?))
            .await?;
    }
    app.tick("warnings").await?;
    assert!(
        Warning::find(again).await?.unwrap().closed_at.is_none(),
        "nothing observed it"
    );

    // Box 2 runs again and its status names the pull request failing: still dismissed.
    machines.lock().unwrap()[1].1 = "running";
    next_round(&app).await?;
    assert_eq!(count(&app, &ada).await, 0);
    assert_eq!(open_rows().await?.len(), 1);

    Ok(())
}

/// Review (d): the tick asks with a token that outlives a restart of the Kitchen. Under simulated
/// GitHub that is the launcher as their last sign-in kept them, not the copy a sign-in leaves in
/// the process's memory.
#[laravel::test(app = simulated_app)]
async fn the_pull_request_tick_goes_on_after_a_restart(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    launched_box("ada", "demo", 1).await?;
    let user = User::first_where(User::login.eq("ada")).await?.expect("ada");
    app::actions::github::forget_newest_token(&user);
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    next_round(&app).await?;
    assert_eq!(count(&app, &ada).await, 1);

    Ok(())
}

/// Review (g): a round asks about [`pull_status::ROUND_PULLS`] pull requests at most, the Boxes
/// asked about longest ago first, so the next round goes on with the rest.
#[laravel::test(app = simulated_app)]
async fn a_round_of_the_pull_request_tick_is_bounded(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let boxes = pull_status::ROUND_PULLS + 5;
    let mut records = Vec::new();
    for number in 1..=boxes as u64 {
        records.push(launched_box("ada", "demo", number).await?.0);
    }
    let names: Vec<String> = records.iter().map(|record| record.machine.clone()).collect();
    let machines = Arc::new(Mutex::new(names.into_iter().map(|name| (name, "running")).collect()));
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&machines, &answer);
    app.tick("t3-attention").await?;

    let asked = || async {
        let mut asked = 0;
        for record in &records {
            asked += usize::from(pull_status::cached(record).await.unwrap().is_some());
        }
        asked
    };
    app.tick("pull-statuses").await?;
    assert_eq!(asked().await, pull_status::ROUND_PULLS);
    app.travel(2.minutes());
    app.tick("t3-attention").await?;
    app.tick("pull-statuses").await?;
    assert_eq!(asked().await, boxes, "the rest, first");

    Ok(())
}

fn live_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ])
        .create()
}

fn pull_five() -> Value {
    json!({
        "number": 5, "html_url": "https://github.com/moyn-dev/kitchen/pull/5", "title": "Fix it",
        "state": "open", "merged_at": null, "mergeable": true, "mergeable_state": "clean",
        "head": { "sha": "sha5", "label": "moyn-dev:issues/1" },
        "updated_at": "2026-12-23T10:00:00Z",
    })
}

/// Requests about the repository, the token's mint left out.
fn asked(http: &client::HttpFake) -> usize {
    http.recorded()
        .iter()
        .filter(|(request, _)| request.url().contains("/repos/"))
        .count()
}

/// Reviews (d) and (g) with GitHub itself: in `app` mode the tick asks as the Kitchen's App, for
/// the Box's repository alone, and needs no person's token; a rate limit ends the round and every
/// round until GitHub's reset.
#[laravel::test(app = live_app)]
async fn the_tick_asks_as_the_app_and_stops_at_a_rate_limit_until_its_reset(_app: Application) -> laravel::Result<()> {
    installed(granted()).await?;
    create!(User::factory() { login: "ada" }).await?;
    let (record, _) = launched_box("ada", "kitchen", 1).await?;
    let ada = User::find(record.user_id).await?.expect("ada");
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-kitchen-1"]), &answer);
    let limited = Arc::new(Mutex::new(false));
    let limit = limited.clone();
    let reset = Timestamp::from(laravel::now()).as_second() + 30 * 60;
    let http = client::fake()
        .with(MINT_PATH, minted(granted()))
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*",
            move |_: &client::Request| {
                if *limit.lock().unwrap() {
                    return client::response()
                        .status(403)
                        .header("x-ratelimit-remaining", "0")
                        .header("x-ratelimit-reset", &reset.to_string())
                        .json(json!({"message": "API rate limit exceeded"}));
                }
                client::response().json(json!([pull_five()]))
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/1",
            json!({"number": 1, "title": "An issue", "state": "open"}),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/5", pull_five())
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/sha5/status?*",
            json!({"statuses": [{"state": "failure"}]}),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/sha5/check-runs?*",
            json!({"check_runs": []}),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/5/reviews?*", json!([]))
        .prevent_stray_requests();
    _app.tick("t3-attention").await?;

    pull_status::refresh_running().await?;
    warnings::tick().await?;
    assert_eq!(warnings::count(&ada).await?, 1);
    http.assert_sent(|request| {
        request.url().contains("/repos/moyn-dev/kitchen/pulls")
            && request.header("authorization") == Some(&format!("Bearer {BOX_TOKEN}"))
    });

    *limited.lock().unwrap() = true;
    _app.travel(3.minutes());
    _app.tick("t3-attention").await?;
    let before = asked(&http);
    pull_status::refresh_running().await?;
    let limited_once = asked(&http);
    assert_eq!(limited_once, before + 1, "the round stops at the limit");
    _app.travel(5.minutes());
    _app.tick("t3-attention").await?;
    pull_status::refresh_running().await?;
    assert_eq!(asked(&http), limited_once, "nothing is asked before the reset");

    *limited.lock().unwrap() = false;
    _app.travel(26.minutes());
    _app.tick("t3-attention").await?;
    pull_status::refresh_running().await?;
    assert!(asked(&http) > limited_once, "asked again after the reset");

    Ok(())
}
