//! Each thread's context and cost per turn, and the cache rebuilds (#524), where people see them:
//! a running Box's threads on its row status, the Dashboard's and MCP's `attention`, MCP's
//! `box_stats`, `search_sessions` and `session_export`, and the Statistics page's rebuilds and
//! export. All of it from the session index of a capture or archive, with the explorer's access.

mod support;

use app::actions::agent_sessions::index;
use app::models::{Archive, BoxActivitySample, BoxRecord, JotIdentity};
use laravel::http::client;
use laravel::model::{create, row};
use laravel::process::{self, ProcessFake};
use laravel::storage::{self, FakeDisk};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use support::cli::*;
use support::sessions::*;

const CODEX_KEY: &str = "01a2805a-60b2-7480-a974-0625b714b290";

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
}

fn bob() -> Person {
    Person::new("bob").reads("moyn-dev/kitchen")
}

fn carol() -> Person {
    Person::new("carol")
}

/// Signs the person in on the web and links their jot identity, so their jot token reaches MCP.
async fn signed_in(app: &Application, person: &Person) -> laravel::Result<TestResponse> {
    let page = sign_in(app, person).await;
    create!(JotIdentity {
        user_id: user(person.login).await?.id,
        identity_id: person.login,
        linked_at: laravel::now(),
    })
    .await?;

    Ok(page)
}

/// The tool's result as `login` calls it: `structuredContent`, or `Err` with the refusal.
async fn tool(app: &Application, login: &'static str, name: &str, arguments: Value) -> Result<Value, String> {
    let _jot = client::fake()
        .with(
            "https://jot.moyn.dev/_api/auth/automation-token",
            json!({"access_token": "jot-access"}),
        )
        .with("https://jot.moyn.dev/_api/whoami", json!({"id": login}))
        .prevent_stray_requests();
    let rpc = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let answer = post(app, &format!("jot-mcp-{login}"), "/mcp", rpc)
        .await
        .assert_ok()
        .json();
    match answer["result"]["isError"].as_bool() {
        Some(false) => Ok(answer["result"]["structuredContent"].clone()),
        _ => Err(answer.to_string()),
    }
}

async fn ok(app: &Application, login: &'static str, name: &str, arguments: Value) -> Value {
    tool(app, login, name, arguments)
        .await
        .unwrap_or_else(|refused| panic!("{name}: {refused}"))
}

/// Lena's running Box for issue 7 and its capture, indexed: Claude Code's `s-1` and `s-turns`,
/// Codex's session, and T3's `thr-a` (on Codex's) and `thr-sub` (on `s-turns`).
async fn captured_box(disk: &FakeDisk) -> laravel::Result<(BoxRecord, Archive)> {
    captured_box_of(disk, &turns_and_threads().await).await
}

async fn captured_box_of(disk: &FakeDisk, tar: &[u8]) -> laravel::Result<(BoxRecord, Archive)> {
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let mut capture = create!(Archive {
        file: "lena-kitchen-7-capture.tar.zst",
        machine: &record.machine,
        box_id: record.id,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        captured_at: Some(laravel::now()),
    })
    .await?;
    keep(disk, &mut capture, tar).await?;
    index::run(10).await?;
    let capture = Archive::find(capture.id).await?.expect("the capture");

    Ok((record, capture))
}

/// `sc ls` lists the Box running, and its T3 has `thr-a` working, `thr-sub` settled and `thr-new`,
/// whose session the index has not read.
fn sandcastle(machine: &str) -> ProcessFake {
    let threads = json!({"threads": [
        {"id": "thr-a", "title": "Thread A", "status": "running"},
        {"id": "thr-sub", "title": "Thread Sub", "status": "idle"},
        {"id": "thr-new", "title": "Thread New", "status": "idle"},
    ]});
    process::fake()
        .with(
            "sc ls --json *",
            json!({"listings": [{"path": PROJECT, "entries": [{"name": machine, "kind": "machine", "state": "running"}]}]})
                .to_string(),
        )
        .with(
            &format!("sc connect -q */{machine} -- *bash -s*"),
            format!("Pairings: []\nDevices: []\nThreads: {threads}"),
        )
        .prevent_stray_processes()
}

fn close(actual: &Value, expected: f64) -> bool {
    actual.as_f64().is_some_and(|actual| (actual - expected).abs() < 1e-9)
}

fn thread<'a>(status: &'a Value, title: &str) -> &'a Value {
    status["threads"]["threads"]
        .as_array()
        .expect("threads")
        .iter()
        .find(|thread| thread["title"] == title)
        .expect("the thread")
}

/// What the index writes of a session whose turns from the fifth on are large.
async fn make_large(session_key: &str) -> laravel::Result<()> {
    indexed_context(session_key, 250_000, Some(5)).await
}

/// What the activity sampler saw of `thr-sub` a second from now: its context is `tokens`, before
/// the index read any turn of it (#551).
async fn sampled_context(app: &Application, record: &BoxRecord, tokens: i64) -> laravel::Result<()> {
    app.travel(1.seconds());
    let now = Timestamp::from(laravel::now());
    let threads = json!({"thr-sub": {"title": "Sampled", "agent": "claudeAgent", "tool_calls": 1,
        "last_at": now.to_string(), "signals": {"working": true, "last_record_at": now.to_string(),
        "context_tokens": tokens}}});
    BoxActivitySample::insert(vec![row!(BoxActivitySample {
        machine: record.machine.as_str(),
        box_id: Some(record.id),
        sampled_at: now,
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

/// What the index writes of a session whose context is `tokens` now, large since `since` (#551).
async fn indexed_context(session_key: &str, tokens: i64, since: Option<i64>) -> laravel::Result<()> {
    laravel::db::query!(
        "UPDATE agent_sessions SET context_tokens = {tokens}, large_since_turn = {since} WHERE session_key = {session_key}"
    )
    .update()
    .await?;
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_running_threads_context_shows_from_its_captures_index_and_a_large_one_asks_for_attention(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let bob = signed_in(&app, &bob()).await?;
    let carol = signed_in(&app, &carol()).await?;
    let disk = storage::fake("local")?;
    let (record, capture) = captured_box(&disk).await?;
    let _processes = sandcastle(&record.machine);
    app.tick("t3-attention").await?;
    let status_of = |who: &TestResponse| {
        app.get(format!("/boxes/{}/status", record.machine))
            .with_cookies_from(who)
    };

    let status = status_of(&lena).await.assert_ok().json();
    let as_of = capture.captured_at.expect("captured").to_string();
    let sub = &thread(&status, "Thread Sub")["context"];
    assert_eq!(sub["agent"], "claude");
    assert_eq!(sub["session"], "s-turns");
    assert_eq!(
        (&sub["turns"], &sub["context_tokens"], &sub["peak_context_tokens"]),
        (&json!(5), &json!(30_005), &json!(210_005))
    );
    assert_eq!(
        (&sub["cache_read_tokens"], &sub["cache_write_tokens"], &sub["rebuilds"]),
        (&json!(220_000), &json!(83_000), &json!(1))
    );
    assert!(close(&sub["last_turn_cost_usd"], 0.241_02), "{sub}");
    assert!(close(&sub["turn_cost_usd"], 0.697_12 / 5.0), "{sub}");
    assert!(close(&sub["over_200k_share"], 98_020.0 / 697_120.0), "{sub}");
    assert_eq!(sub["as_of"], as_of, "the capture's time");
    let a = &thread(&status, "Thread A")["context"];
    assert_eq!((&a["agent"], &a["session"]), (&json!("codex"), &json!(CODEX_KEY)));
    assert_eq!(
        (&a["turns"], &a["turn_cost_usd"]),
        (&json!(2), &Value::Null),
        "Codex has no price"
    );
    assert!(
        thread(&status, "Thread New").get("context").is_none(),
        "a thread the index has not read shows nothing, not zeros"
    );
    status_of(&bob).await.assert_ok();
    status_of(&carol).await.assert_not_found();

    app.get("/warnings")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("warnings", json!([]))
        .etc();
    assert_eq!(
        ok(&app, "lena", "attention", json!({})).await["large_context"],
        json!([])
    );

    make_large("s-turns").await?;
    app.tick("warnings").await?;
    app.get("/warnings")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("warnings.0.kind", "large_context")
        .equals("warnings.0.box_id", record.box_id().to_string())
        .equals("warnings.0.machine", record.machine.as_str())
        .equals("warnings.0.thread_title", "Thread Sub")
        .equals("warnings.0.context.context_tokens", 250_000)
        .equals("warnings.0.since", as_of.as_str())
        .equals("warnings.0.can_reach", true)
        .missing("warnings.1")
        .etc();
    let mcp = ok(&app, "lena", "attention", json!({})).await;
    assert_eq!(mcp["large_context"][0]["thread"], "thr-sub", "{mcp}");
    assert_eq!(mcp["large_context"][0]["title"], "Thread Sub");
    assert_eq!(mcp["large_context"][0]["box"], record.machine.as_str());
    assert_eq!(mcp["large_context"][0]["context_tokens"], 250_000);
    assert_eq!(mcp["large_context"][0]["as_of"], as_of);
    assert_eq!(mcp["large_context"].as_array().unwrap().len(), 1);
    assert_eq!(mcp["waiting"], json!([]));

    app.get("/warnings")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("warnings", json!([]))
        .etc();
    assert_eq!(
        ok(&app, "carol", "attention", json!({})).await["large_context"],
        json!([]),
        "a Box the person cannot reach is not listed"
    );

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

/// The ids of the warnings the person's page lists.
async fn listed(app: &Application, person: &TestResponse) -> Vec<u64> {
    let page = app.get("/warnings").with_cookies_from(person).await;
    let page = page.assert_inertia();
    page.prop("warnings")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|warning| warning["id"].as_u64().unwrap())
        .collect()
}

async fn dismiss(app: &Application, person: &TestResponse, id: u64) {
    app.post("/warnings/dismissals")
        .with_cookies_from(person)
        .json(json!({"warning": id}))
        .await
        .assert_redirect_to("/warnings");
}

/// A dismissed large context stays dismissed while it is large, and once it was compacted and
/// grew past the limit again it is a new warning, even when no run of the tick saw it small: the
/// index's turn says so (#551).
#[laravel::test(app = simulated_app)]
async fn a_large_context_dismissed_comes_back_as_new_once_it_was_compacted_and_grew_again(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let (record, _) = captured_box(&disk).await?;
    let _processes = sandcastle(&record.machine);
    app.tick("t3-attention").await?;
    indexed_context("s-turns", 250_000, Some(4)).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 1);
    let first = listed(&app, &lena).await;

    dismiss(&app, &lena, first[0]).await;
    assert_eq!(count(&app, &lena).await, 0);
    app.tick("warnings").await?;
    app.get("/warnings")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("warnings", json!([]))
        .equals("dismissed", 1)
        .equals("warnings_count", 0)
        .etc();

    // Compacted, then grown past the limit again before any run of the tick: a later turn.
    indexed_context("s-turns", 30_000, None).await?;
    indexed_context("s-turns", 250_000, Some(9)).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 1, "it grew past the limit again");
    let again = listed(&app, &lena).await;
    assert_ne!(again, first, "another occurrence");
    app.get("/warnings")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("dismissed", 0)
        .etc();

    Ok(())
}

/// Review (a): a large context the activity sample saw before the index named its turn keeps its
/// dismissal when the index names it, and a compaction the tick saw ends it, so the next large
/// context is a new warning, also once the index names that one's turn (#551).
#[laravel::test(app = simulated_app)]
async fn a_large_context_dismissed_before_the_index_named_its_turn_stays_one_occurrence(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let (record, _) = captured_box(&disk).await?;
    let _processes = sandcastle(&record.machine);
    app.tick("t3-attention").await?;
    sampled_context(&app, &record, 250_000).await?;
    app.tick("warnings").await?;
    let first = listed(&app, &lena).await;
    assert_eq!(first.len(), 1);
    dismiss(&app, &lena, first[0]).await;
    assert_eq!(count(&app, &lena).await, 0);

    indexed_context("s-turns", 250_000, Some(4)).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 0, "the same occurrence, now named");

    // Compacted while T3 answers: the occurrence ends.
    indexed_context("s-turns", 30_000, None).await?;
    sampled_context(&app, &record, 30_000).await?;
    app.tick("warnings").await?;
    // Large again, seen first without a turn: new, and still new once the index names it.
    sampled_context(&app, &record, 250_000).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 1, "the next occurrence is new");
    indexed_context("s-turns", 250_000, Some(9)).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 1);
    let next = listed(&app, &lena).await;
    assert_eq!(next.len(), 1);
    assert_ne!(next, first);

    Ok(())
}

/// Review 3, finding 5: a session whose last record is a compaction has no large context, though
/// its last turn was large: the large-context warning closes and none opens, while the context's
/// numbers stay what the index read. The real Claude Code fixture, up to its `compact_boundary`.
#[laravel::test(app = simulated_app)]
async fn a_recorded_compaction_ends_a_large_context_before_the_next_turn(app: Application) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let boundary = TURNS.find("compact_boundary").expect("a compaction");
    let ends_compacted = &TURNS[..boundary + TURNS[boundary..].find('\n').expect("a line")];
    let tar = tar_of(&[
        (TURNS_PATH, ends_compacted.as_bytes().to_vec()),
        (T3_PATH, t3_database_then(PROVIDER_THREADS).await),
    ]);
    let (record, _) = captured_box_of(&disk, &tar).await?;
    let _processes = sandcastle(&record.machine);
    app.tick("t3-attention").await?;

    let status = app
        .get(format!("/boxes/{}/status", record.machine))
        .with_cookies_from(&lena)
        .await
        .assert_ok()
        .json();
    let sub = &thread(&status, "Thread Sub")["context"];
    assert_eq!(
        (&sub["context_tokens"], &sub["large_since_turn"]),
        (&json!(210_005), &Value::Null),
        "the last turn's context, compacted since"
    );
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 0);
    assert_eq!(
        ok(&app, "lena", "attention", json!({})).await["large_context"],
        json!([])
    );

    // A warning open from before the compaction closes once the index reads it.
    indexed_context("s-turns", 210_005, Some(4)).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 1);
    indexed_context("s-turns", 210_005, None).await?;
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 0, "compacted");

    Ok(())
}

/// Review 4, finding 3: the sample saw a dismissed large context shrink and grow again while the
/// index still named the first occurrence's turn. The second occurrence does not take that turn,
/// so once the index names its own turn it is still the one occurrence, and its dismissal holds.
#[laravel::test(app = simulated_app)]
async fn a_context_that_shrinks_and_grows_between_captures_is_one_new_occurrence(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let (record, _) = captured_box(&disk).await?;
    let _processes = sandcastle(&record.machine);
    app.tick("t3-attention").await?;
    indexed_context("s-turns", 250_000, Some(4)).await?;
    app.tick("warnings").await?;
    let first = listed(&app, &lena).await;
    assert_eq!(first.len(), 1);
    dismiss(&app, &lena, first[0]).await;

    sampled_context(&app, &record, 30_000).await?;
    app.tick("warnings").await?;
    sampled_context(&app, &record, 250_000).await?;
    app.tick("warnings").await?;
    let second = listed(&app, &lena).await;
    assert_eq!(second.len(), 1, "a new occurrence");
    assert_ne!(second, first);
    dismiss(&app, &lena, second[0]).await;

    indexed_context("s-turns", 250_000, Some(9)).await?;
    app.tick("warnings").await?;
    assert_eq!(
        count(&app, &lena).await,
        0,
        "the index named the second occurrence's turn"
    );
    let rows = app::models::Warning::query().get().await?;
    assert_eq!(rows.len(), 2, "two occurrences: {rows:?}");

    Ok(())
}

/// Review 5: two shrink-and-grow cycles before the index reads again. The third occurrence must
/// not take the first one's turn either, so the reindex that names its own turn leaves it one.
#[laravel::test(app = simulated_app)]
async fn a_context_that_shrinks_and_grows_twice_between_captures_keeps_its_dismissal(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let (record, _) = captured_box(&disk).await?;
    let _processes = sandcastle(&record.machine);
    app.tick("t3-attention").await?;
    indexed_context("s-turns", 250_000, Some(4)).await?;
    app.tick("warnings").await?;
    dismiss(&app, &lena, listed(&app, &lena).await[0]).await;

    for _ in 0..2 {
        sampled_context(&app, &record, 30_000).await?;
        app.tick("warnings").await?;
        sampled_context(&app, &record, 250_000).await?;
        app.tick("warnings").await?;
    }
    let third = listed(&app, &lena).await;
    assert_eq!(third.len(), 1, "a third occurrence");
    dismiss(&app, &lena, third[0]).await;

    indexed_context("s-turns", 250_000, Some(9)).await?;
    app.tick("warnings").await?;
    assert_eq!(
        count(&app, &lena).await,
        0,
        "the index named the third occurrence's turn"
    );
    assert_eq!(app::models::Warning::query().get().await?.len(), 3);

    Ok(())
}

/// Review 4, finding 4: a session the index read before version 8 has no `large_since_turn`, which
/// says nothing of a compaction, so its large context is large until the reindex.
#[laravel::test(app = simulated_app)]
async fn a_session_indexed_before_version_8_is_large_by_its_tokens(app: Application) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let (record, capture) = captured_box(&disk).await?;
    let _processes = sandcastle(&record.machine);
    app.tick("t3-attention").await?;
    indexed_context("s-turns", 250_000, None).await?;
    laravel::db::query!("UPDATE archives SET index_version = 7 WHERE id = {capture.id}")
        .update()
        .await?;

    let large = ok(&app, "lena", "attention", json!({})).await["large_context"].clone();
    assert_eq!(large.as_array().map(Vec::len), Some(1), "{large}");
    app.tick("warnings").await?;
    assert_eq!(count(&app, &lena).await, 1);

    Ok(())
}
