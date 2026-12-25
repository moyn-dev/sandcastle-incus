//! The Warnings page and the navigation's count (#551). Each warning is a stored occurrence that
//! the background tick `warnings` alone opens and closes, from what the `t3-attention` tick, the
//! activity sampler and the pull request status stored; a dismissal covers that occurrence. The
//! tests run the ticks themselves, as `src/testing.rs` turns them off.

mod support;

use std::sync::{Arc, Mutex};

use app::actions::github::RepositoryAccess;
use app::actions::{pull_status, visibility, warnings};
use app::models::{BoxActivitySample, BoxRecord, Warning};
use laravel::cache;
use laravel::model::row;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Value, json};
use support::cli::*;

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
    app.travel(1.seconds());
    sampled_since(record.id, &record.machine, true, "2026-12-23T10:30:00Z").await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 2);
    assert!(!ids(&app, &ada).await.contains(&looping));

    Ok(())
}

/// Review 3, finding 1: a Box that stops keeps its looping thread counted for a while, and the
/// page lists it with no details: the stopped Box's caches hold no thread, so `live` is `null`.
#[laravel::test(app = simulated_app)]
async fn a_stopped_boxs_warning_is_listed_without_its_details(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let machines = fleet(&["ada-demo-1"]);
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let _processes = sandcastle_of(&machines, &answer);
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;

    machines.lock().unwrap()[0].1 = "stopped";
    app.travel(20.seconds());
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("warnings.0.kind", "looping")
        .equals("warnings.0.live", Value::Null)
        .equals("warnings.0.thread_title", Value::Null)
        .equals("warnings.0.machine", record.machine.as_str())
        .etc();

    Ok(())
}

/// Review 3, finding 4: two Boxes of one person whose T3s give their threads the same IDs have a
/// warning each: a thread's occurrence is its Box's.
#[laravel::test(app = simulated_app)]
async fn two_boxes_with_the_same_thread_ids_have_a_warning_each(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (first, _) = launched_box("ada", "demo", 1).await?;
    let (second, _) = launched_box("ada", "demo", 2).await?;
    sampled(first.id, &first.machine, true).await?;
    sampled(second.id, &second.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1", "ada-demo-2"]), &answer);
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;

    let looping: Vec<Option<u64>> = open_rows()
        .await?
        .iter()
        .filter(|row| row.kind == app::models::WarningKind::Looping)
        .map(|row| row.box_id)
        .collect();
    assert_eq!(looping, [Some(first.id), Some(second.id)]);
    assert_eq!(count(&app, &ada).await, 4, "a loop and a stall on each Box");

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

/// Review 6: a loop's `since` comes from the live sample, so one that names a closed occurrence's
/// `since` again (a parent thread's loop resumed after a subagent's) is a new occurrence, counted
/// again, and a dismissal of the loop between carries to neither.
#[laravel::test(app = simulated_app)]
async fn a_resumed_loop_with_an_earlier_since_is_new_again(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    let parent = ids(&app, &ada).await[0];
    dismiss(&app, &ada, parent).await.assert_redirect_to("/warnings");
    assert_eq!(count(&app, &ada).await, 1, "the stall alone");

    sampled_since(record.id, &record.machine, true, "2026-12-23T10:30:00Z").await?;
    app.tick("warnings").await?;
    let subagent = *ids(&app, &ada)
        .await
        .iter()
        .find(|id| **id != parent)
        .expect("a new loop");
    dismiss(&app, &ada, subagent).await.assert_redirect_to("/warnings");
    assert_eq!(count(&app, &ada).await, 1);

    sampled(record.id, &record.machine, true).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 2, "the resumed loop counts again");
    let resumed = ids(&app, &ada).await;
    assert!(!resumed.contains(&parent) && !resumed.contains(&subagent));

    Ok(())
}

/// Review 7: a thread that T3 lists again before the sampler read the Box anew still has the
/// health of the sample from before its loop was seen to end. No occurrence opens from that
/// sample; the next one decides.
#[laravel::test(app = simulated_app)]
async fn a_sample_from_before_a_loop_ended_opens_no_new_warning(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    sampled(record.id, &record.machine, true).await?;
    let answer: Answer = Arc::new(Mutex::new(threads("Thread loop")));
    let _processes = sandcastle(&answer);
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    let looping = ids(&app, &ada).await[0];
    dismiss(&app, &ada, looping).await.assert_redirect_to("/warnings");

    app.travel(1.seconds());
    *answer.lock().unwrap() = t3(json!([{"id": "still", "title": "Thread still", "status": "running"}]));
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    assert!(
        Warning::find(looping).await?.unwrap().closed_at.is_some(),
        "T3 no longer lists it"
    );

    app.travel(1.seconds());
    *answer.lock().unwrap() = threads("Thread loop");
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    assert_eq!(
        count(&app, &ada).await,
        1,
        "the stall alone: the loop's sample is older than its end"
    );

    app.travel(1.seconds());
    sampled(record.id, &record.machine, true).await?;
    app.tick("warnings").await?;
    assert_eq!(
        count(&app, &ada).await,
        2,
        "a sample after the end that still shows the loop"
    );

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

/// A Box card asks for the Box's pull request status, with the person's own token, as an open
/// Dashboard does every 45 seconds.
async fn card(app: &Application, person: &TestResponse, record: &BoxRecord) {
    support::answered(app, person, &format!("/boxes/{}/status", record.machine))
        .await
        .assert_ok();
}

/// Time for every status and check GitHub gave to be asked again (a pass is kept 10 minutes),
/// the cards of `records` asking, then one round of each tick.
async fn next_round(app: &Application, person: &TestResponse, records: &[&BoxRecord]) -> laravel::Result<()> {
    app.travel(11.minutes());
    app.tick("t3-attention").await?;
    for record in records {
        card(app, person, record).await;
    }
    app.tick("warnings").await
}

/// A pull request's warning comes from the status the Box cards asked for, one per pull request
/// across the person's Boxes. Its occurrence is no one Box's, so deleting one of two Boxes that
/// list it keeps it, and it ends once a status says the checks pass.
#[laravel::test(app = simulated_app)]
async fn a_failing_pull_request_is_a_warning_from_the_cards_status_and_outlives_one_of_its_boxes(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, second) = two_boxes_on_one_branch().await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1", "ada-demo-2"]), &answer);
    app.tick("t3-attention").await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 0, "no card asked GitHub yet");

    card(&app, &ada, &first).await;
    card(&app, &ada, &second).await;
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
    next_round(&app, &ada, &[&second]).await?;
    assert_eq!(open_rows().await?.len(), 1);
    assert_eq!(count(&app, &ada).await, 0, "still dismissed");

    // The checks pass: the occurrence ends.
    let ada = sign_in(&app, &ada_with_pull(false)).await;
    next_round(&app, &ada, &[&second]).await?;
    assert_eq!(open_rows().await?.len(), 0);

    // They fail again: a new warning.
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    next_round(&app, &ada, &[&second]).await?;
    assert_eq!(count(&app, &ada).await, 1);

    Ok(())
}

/// Review 3, finding 3: a failure is asked again at every card poll, so a check run again on the
/// same commit that passes ends the occurrence at the next poll, and one that then fails again is
/// a new warning. A pass is kept for 10 minutes: a fail within them shows once they are over, and
/// a pass and a fail between two polls are never seen.
#[laravel::test(app = simulated_app)]
async fn checks_that_pass_and_fail_again_on_the_same_commit_are_a_new_warning(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    card(&app, &ada, &record).await;
    app.tick("warnings").await?;
    let first = ids(&app, &ada).await;
    assert_eq!(first.len(), 1);
    dismiss(&app, &ada, first[0]).await.assert_redirect_to("/warnings");
    let sha = Warning::find(first[0]).await?.unwrap().marker;

    // Run again, it passes: the next poll sees it, though the commit and the pull request are
    // unchanged.
    let ada = sign_in(&app, &ada_with_pull(false)).await;
    app.travel(21.seconds());
    card(&app, &ada, &record).await;
    app.tick("warnings").await?;
    assert!(
        Warning::find(first[0]).await?.unwrap().closed_at.is_some(),
        "the pass was seen"
    );

    // Run again, it fails: the pass is kept for 10 minutes, then the failure is a new warning.
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    app.travel(21.seconds());
    card(&app, &ada, &record).await;
    app.tick("warnings").await?;
    assert_eq!(open_rows().await?.len(), 0, "the pass is kept");
    app.travel(10.minutes());
    card(&app, &ada, &record).await;
    app.tick("warnings").await?;
    let again = ids(&app, &ada).await;
    assert_eq!(again.len(), 1, "counted, not dismissed");
    assert_ne!(again, first);
    assert_eq!(Warning::find(again[0]).await?.unwrap().marker, sha, "the same commit");

    Ok(())
}

/// A stopped Box's old status does not keep a pull request failing once a running Box's newer
/// status says it passes; and statuses that expire close nothing, so the dismissal is there when
/// a status comes back.
#[laravel::test(app = simulated_app)]
async fn a_stopped_boxs_old_status_pins_nothing_and_an_expired_one_erases_no_dismissal(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, second) = two_boxes_on_one_branch().await?;
    let machines = fleet(&["ada-demo-1", "ada-demo-2"]);
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&machines, &answer);
    next_round(&app, &ada, &[&first, &second]).await?;
    let failing = ids(&app, &ada).await[0];
    dismiss(&app, &ada, failing).await.assert_redirect_to("/warnings");

    // Box 1 stops with its status saying failing, and no card asks for it; Box 2's card sees
    // the checks pass.
    machines.lock().unwrap()[0].1 = "stopped";
    let ada = sign_in(&app, &ada_with_pull(false)).await;
    next_round(&app, &ada, &[&second]).await?;
    assert!(
        pull_status::cached(&first).await?.unwrap().pulls[0].checks == pull_status::Checks::Failing,
        "the stopped Box's status is as it was"
    );
    assert!(Warning::find(failing).await?.unwrap().closed_at.is_some());

    // Failing again, dismissed; then both stop and every status expires.
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    next_round(&app, &ada, &[&second]).await?;
    let again = ids(&app, &ada).await[0];
    dismiss(&app, &ada, again).await.assert_redirect_to("/warnings");
    machines.lock().unwrap()[1].1 = "stopped";
    forget_status(&first).await?;
    forget_status(&second).await?;
    app.tick("warnings").await?;
    assert!(
        Warning::find(again).await?.unwrap().closed_at.is_none(),
        "nothing observed it"
    );

    // Box 2 runs again and its status names the pull request failing: still dismissed.
    machines.lock().unwrap()[1].1 = "running";
    next_round(&app, &ada, &[&second]).await?;
    assert_eq!(count(&app, &ada).await, 0);
    assert_eq!(open_rows().await?.len(), 1);

    Ok(())
}

/// Review 7: a status older than the open row cannot say the row's commit changed. Box 2's
/// newer status saw a new commit fail and that occurrence was dismissed; once that status is
/// gone, Box 1's older status of the first commit splits nothing and brings nothing back.
#[laravel::test(app = simulated_app)]
async fn an_older_status_of_another_commit_splits_no_dismissed_warning(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, second) = two_boxes_on_one_branch().await?;
    let machines = fleet(&["ada-demo-1", "ada-demo-2"]);
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&machines, &answer);
    next_round(&app, &ada, &[&first, &second]).await?;
    let first_commit = ids(&app, &ada).await[0];

    // Box 2's card sees a new commit fail.
    app.travel(1.minutes());
    let mut status = pull_status::cached(&second).await?.expect("cached");
    status.pulls[0].head_sha = "b".repeat(40);
    status.checked_at = Some(Timestamp::from(laravel::now()));
    cache::store("database")?
        .put(
            &format!("box-status:{}:{}", second.machine, second.target()?),
            &status,
            7.days(),
        )
        .await?;
    app.tick("warnings").await?;
    let new_commit = ids(&app, &ada).await;
    assert_eq!(new_commit.len(), 1);
    assert_ne!(new_commit[0], first_commit, "the new commit is a new occurrence");
    dismiss(&app, &ada, new_commit[0]).await.assert_redirect_to("/warnings");

    app.travel(1.seconds());
    forget_status(&second).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 0, "Box 1's older status changes nothing");
    assert_eq!(
        open_rows().await?.iter().map(|row| row.id).collect::<Vec<_>>(),
        new_commit
    );

    Ok(())
}

/// The status of `record` expired from the cache.
async fn forget_status(record: &BoxRecord) -> laravel::Result<()> {
    cache::store("database")?
        .forget(&format!("box-status:{}:{}", record.machine, record.target()?))
        .await?;
    Ok(())
}

/// Review 3, finding 2: once the status of the stopped Box a pull request came from expired, a
/// status of another Box of the repository, on another branch, which never listed the pull
/// request, closes nothing: the dismissal stays until a status that lists it says how it stands.
#[laravel::test(app = simulated_app)]
async fn another_boxs_status_that_never_listed_a_pull_request_erases_no_dismissal(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, _) = launched_box("ada", "demo", 1).await?;
    let (other, _) = launched_box("ada", "demo", 2).await?;
    let machines = fleet(&["ada-demo-1", "ada-demo-2"]);
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&machines, &answer);
    next_round(&app, &ada, &[&first, &other]).await?;
    assert!(
        pull_status::cached(&other).await?.unwrap().pulls.is_empty(),
        "issue 2's Box has no pull request"
    );
    let failing = ids(&app, &ada).await;
    assert_eq!(failing.len(), 1);
    dismiss(&app, &ada, failing[0]).await.assert_redirect_to("/warnings");

    // Box 1 stops and its status expires; Box 2's card goes on asking.
    machines.lock().unwrap()[0].1 = "stopped";
    forget_status(&first).await?;
    next_round(&app, &ada, &[&other]).await?;
    next_round(&app, &ada, &[&other]).await?;
    assert!(
        Warning::find(failing[0]).await?.unwrap().closed_at.is_none(),
        "another Box's status never listed it"
    );

    // Box 1 runs again and its status lists the pull request failing: still dismissed.
    machines.lock().unwrap()[0].1 = "running";
    next_round(&app, &ada, &[&first, &other]).await?;
    assert_eq!(count(&app, &ada).await, 0);
    assert_eq!(open_rows().await?.len(), 1);

    Ok(())
}

/// Review 4, finding 1: a card lists ten pull requests at most, so eleven newer ones on the branch
/// push a pull request whose checks still fail out of the list. Not listed is not seen: its row
/// stays open, leaves the count, and keeps its dismissal when a status lists it again.
#[laravel::test(app = simulated_app)]
async fn a_pull_request_the_cards_list_leaves_out_is_not_seen_and_keeps_its_dismissal(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    next_round(&app, &ada, &[&record]).await?;
    let failing = ids(&app, &ada).await;
    assert_eq!(failing.len(), 1);
    dismiss(&app, &ada, failing[0]).await.assert_redirect_to("/warnings");

    let heads: Vec<String> = (5..=16).map(|n| format!("moyn-dev/demo#{n}=issues/1")).collect();
    let crowded = Person::new("ada")
        .writes("moyn-dev/demo")
        .issues("moyn-dev/demo#1,moyn-dev/demo#2")
        .with("heads", &heads.join(","))
        .with("failing", "moyn-dev/demo#5");
    let ada = sign_in(&app, &crowded).await;
    next_round(&app, &ada, &[&record]).await?;
    let urls: Vec<String> = pull_status::cached(&record)
        .await?
        .unwrap()
        .pulls
        .iter()
        .map(|pull| pull.url.clone())
        .collect();
    assert!(!urls.iter().any(|url| url.ends_with("/pull/5")), "{urls:?}");
    assert!(
        Warning::find(failing[0]).await?.unwrap().closed_at.is_none(),
        "no status listed it as not failing"
    );
    assert_eq!(count(&app, &ada).await, 0);

    // Listed again, still failing: the same occurrence, still dismissed.
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    next_round(&app, &ada, &[&record]).await?;
    assert_eq!(count(&app, &ada).await, 0);
    let open = open_rows().await?;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, failing[0]);

    Ok(())
}

/// Review 4, finding 2: Box 1 saw the checks pass and the row closed; Box 2's status, older, still
/// says they fail. Deleting Box 1 does not bring that older failure back: a pull request opens only
/// from a status checked after its last occurrence closed.
#[laravel::test(app = simulated_app)]
async fn a_failure_older_than_the_pass_that_closed_it_opens_nothing(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, second) = two_boxes_on_one_branch().await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1", "ada-demo-2"]), &answer);
    next_round(&app, &ada, &[&first, &second]).await?;
    let failing = ids(&app, &ada).await;
    assert_eq!(failing.len(), 1);

    let ada = sign_in(&app, &ada_with_pull(false)).await;
    next_round(&app, &ada, &[&first]).await?;
    assert!(Warning::find(failing[0]).await?.unwrap().closed_at.is_some());

    first.delete().await?;
    app.travel(1.minutes());
    app.tick("warnings").await?;
    assert_eq!(open_rows().await?.len(), 0, "Box 2's failure is older than the pass");

    // A failure checked after the close is a new occurrence.
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    next_round(&app, &ada, &[&second]).await?;
    assert_eq!(count(&app, &ada).await, 1);

    Ok(())
}

/// What GitHub last said of Ada and `repository`, as a live ask with her token stores it.
async fn ada_may(record: &BoxRecord, repository: &str, access: RepositoryAccess) -> laravel::Result<()> {
    visibility::store(
        record.user_id,
        &repository.parse()?,
        access,
        Timestamp::from(laravel::now()),
    )
    .await
}

/// The number of Ada's warnings the page says are dismissed.
async fn dismissed(app: &Application, person: &TestResponse) -> Value {
    app.get("/warnings")
        .with_cookies_from(person)
        .await
        .assert_inertia()
        .prop("dismissed")
        .cloned()
        .unwrap()
}

/// thieso2's decision on PR #611 (ADR-0007): a launcher whose last answer for the repository is a
/// refusal sees no failing pull request warning of it, counted, listed or dismissed by "all". The
/// row and its dismissal stay: once GitHub allows her again, the warning is back as it was.
#[laravel::test(app = simulated_app)]
async fn a_refused_launcher_sees_no_failing_pull_request_and_its_dismissal_survives(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    card(&app, &ada, &record).await;
    app.tick("warnings").await?;
    let failing = ids(&app, &ada).await;
    assert_eq!(failing.len(), 1);

    ada_may(&record, "moyn-dev/demo", RepositoryAccess::None).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 0);
    assert!(listed(&app, &ada).await.is_empty());
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_dont_see("demo/pull/5");
    app.post("/warnings/dismissals")
        .with_cookies_from(&ada)
        .json(json!({ "all": true }))
        .await;
    assert!(
        Warning::find(failing[0]).await?.unwrap().dismissed_at.is_none(),
        "not dismissed unseen"
    );
    assert!(
        Warning::find(failing[0]).await?.unwrap().closed_at.is_none(),
        "the row stays open"
    );

    ada_may(&record, "moyn-dev/demo", RepositoryAccess::Write).await?;
    assert_eq!(ids(&app, &ada).await, failing, "back as it was");
    dismiss(&app, &ada, failing[0]).await.assert_redirect_to("/warnings");
    ada_may(&record, "moyn-dev/demo", RepositoryAccess::None).await?;
    assert_eq!(dismissed(&app, &ada).await, 0);
    ada_may(&record, "moyn-dev/demo", RepositoryAccess::Write).await?;
    assert_eq!(count(&app, &ada).await, 0, "still dismissed");
    assert_eq!(dismissed(&app, &ada).await, 1);

    Ok(())
}

/// "Show them again" shows only what the person may see now: a failing pull request hidden by a
/// refusal keeps its dismissal, so it is still dismissed once GitHub allows her again.
#[laravel::test(app = simulated_app)]
async fn show_them_again_keeps_a_hidden_dismissal(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    card(&app, &ada, &record).await;
    app.tick("warnings").await?;
    let failing = ids(&app, &ada).await;
    dismiss(&app, &ada, failing[0]).await.assert_redirect_to("/warnings");

    ada_may(&record, "moyn-dev/demo", RepositoryAccess::None).await?;
    assert_eq!(dismissed(&app, &ada).await, 0);
    app.delete("/warnings/dismissals")
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to("/warnings");

    ada_may(&record, "moyn-dev/demo", RepositoryAccess::Write).await?;
    assert_eq!(count(&app, &ada).await, 0, "still dismissed");
    assert_eq!(dismissed(&app, &ada).await, 1);

    Ok(())
}

/// The count cannot ask GitHub, so a failing pull request counts only on an allow of the
/// launcher's from the last 10 minutes (`warnings::ALLOWED_FOR`): with none, or nothing stored,
/// it is hidden until a card or the background refresh asks again with her token.
#[laravel::test(app = simulated_app)]
async fn a_failing_pull_request_counts_only_on_a_recent_allow_of_the_launcher(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    card(&app, &ada, &record).await;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 1);

    app.travel(9.minutes());
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 1, "an allow 9 minutes old");
    app.travel(2.minutes());
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 0, "an allow 11 minutes old");

    let ada = sign_in(&app, &ada_with_pull(true)).await;
    card(&app, &ada, &record).await;
    assert_eq!(count(&app, &ada).await, 1, "her card asked again");
    cache::store("database")?
        .forget(&format!("repository-access:{}:moyn-dev/demo", record.user_id))
        .await?;
    assert_eq!(count(&app, &ada).await, 0, "nothing stored");

    Ok(())
}

/// The answer is the one stored under the Box's own repository, as the card's ask stores it:
/// after a rename, the pull request's url names the new name, and the Box's allow of the old one
/// shows it, while a refusal of the old one hides it.
#[laravel::test(app = simulated_app)]
async fn a_renamed_repository_is_judged_by_the_boxs_own_repository(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    card(&app, &ada, &record).await;
    let mut status = pull_status::cached(&record).await?.expect("cached");
    status.pulls[0].url = status.pulls[0].url.replace("/demo/", "/renamed/");
    cache::store("database")?
        .put(
            &format!("box-status:{}:{}", record.machine, record.target()?),
            &status,
            7.days(),
        )
        .await?;
    ada_may(&record, "moyn-dev/renamed", RepositoryAccess::None).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 1, "the Box's allow of moyn-dev/demo");
    assert_eq!(
        open_rows().await?[0].subject,
        "https://github.com/moyn-dev/renamed/pull/5"
    );

    ada_may(&record, "moyn-dev/demo", RepositoryAccess::None).await?;
    assert_eq!(count(&app, &ada).await, 0, "the Box's refusal of moyn-dev/demo");

    Ok(())
}

/// A refused Box of the launcher hides nothing that another Box of hers, whose repository GitHub
/// allows her, lists: a stopped Box still on the repository's old name, refused, beside a running
/// one on its new name.
#[laravel::test(app = simulated_app)]
async fn another_readable_box_of_the_launcher_shows_what_a_refused_one_lists(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (first, second) = two_boxes_on_one_branch().await?;
    let machines = fleet(&["ada-demo-1", "ada-demo-2"]);
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&machines, &answer);
    next_round(&app, &ada, &[&first, &second]).await?;
    assert_eq!(count(&app, &ada).await, 1);

    machines.lock().unwrap()[0].1 = "stopped";
    let status = pull_status::cached(&first).await?.expect("cached");
    laravel::db::query!("UPDATE boxes SET repo = 'old-demo' WHERE id = {first.id}")
        .update()
        .await?;
    let first = BoxRecord::find(first.id).await?.expect("a Box");
    cache::store("database")?
        .put(
            &format!("box-status:{}:{}", first.machine, first.target()?),
            &status,
            7.days(),
        )
        .await?;
    ada_may(&first, "moyn-dev/old-demo", RepositoryAccess::None).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &ada).await, 1, "Box 2 is allowed and lists it");
    app.get("/warnings")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("warnings.0.machine", second.machine.as_str())
        .etc();

    ada_may(&second, "moyn-dev/demo", RepositoryAccess::None).await?;
    assert_eq!(count(&app, &ada).await, 0, "no allowed Box lists it");

    Ok(())
}

/// A single "Dismiss" judges the row as "Dismiss all" does: from a Warnings tab opened while
/// allowed, a warning hidden since is not found, and keeps no dismissal once GitHub allows her again.
#[laravel::test(app = simulated_app)]
async fn dismissing_one_hidden_warning_is_not_found(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada_with_pull(true)).await;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let answer: Answer = Arc::new(Mutex::new(t3(json!([]))));
    let _processes = sandcastle_of(&fleet(&["ada-demo-1"]), &answer);
    card(&app, &ada, &record).await;
    app.tick("warnings").await?;
    let failing = ids(&app, &ada).await;
    assert_eq!(failing.len(), 1);

    ada_may(&record, "moyn-dev/demo", RepositoryAccess::None).await?;
    dismiss(&app, &ada, failing[0]).await.assert_not_found();
    assert!(Warning::find(failing[0]).await?.unwrap().dismissed_at.is_none());

    ada_may(&record, "moyn-dev/demo", RepositoryAccess::Write).await?;
    assert_eq!(count(&app, &ada).await, 1, "not dismissed unseen");

    Ok(())
}
