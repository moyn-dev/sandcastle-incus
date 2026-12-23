//! Each thread's context and cost per turn, and the cache rebuilds (#524), where people see them:
//! a running Box's threads on its row status, the Dashboard's and MCP's `attention`, MCP's
//! `box_stats`, `search_sessions` and `session_export`, and the Statistics page's rebuilds and
//! export. All of it from the session index of a capture or archive, with the explorer's access.

mod support;

use app::actions::agent_sessions::index;
use app::models::{Archive, BoxRecord, JotIdentity};
use laravel::http::client;
use laravel::model::{create, update};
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
    keep(disk, &mut capture, &turns_and_threads().await).await?;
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

async fn make_large(session_key: &str) -> laravel::Result<()> {
    laravel::db::query!("UPDATE agent_sessions SET context_tokens = 250000 WHERE session_key = {session_key}")
        .update()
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
    let key = format!("context:{}:s-turns:-", record.id);
    app.get("/warnings")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("warnings.0.kind", "large_context")
        .equals("warnings.0.key", key.as_str())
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

async fn dismiss(app: &Application, person: &TestResponse, key: &str) {
    app.post("/warnings/dismissals")
        .with_cookies_from(person)
        .json(json!({"keys": [key]}))
        .await
        .assert_redirect_to("/warnings");
}

/// A dismissed large context stays dismissed while it is large, and once it was compacted and
/// grows past the limit again it is a new warning (#551).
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
    assert_eq!(count(&app, &lena).await, 1);
    let key = format!("context:{}:s-turns:4", record.id);

    dismiss(&app, &lena, &key).await;
    assert_eq!(count(&app, &lena).await, 0);
    app.tick("warnings-sweep").await?;
    app.get("/warnings")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("warnings", json!([]))
        .equals("dismissed", 1)
        .equals("warnings_count", 0)
        .etc();

    // Compacted, then grown past the limit again before any sweep ran: a later turn names it.
    indexed_context("s-turns", 30_000, None).await?;
    indexed_context("s-turns", 250_000, Some(9)).await?;
    // The count is kept for ten seconds.
    app.travel(11.seconds());
    assert_eq!(count(&app, &lena).await, 1, "it grew past the limit again");
    app.get("/warnings")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("warnings.0.key", format!("context:{}:s-turns:9", record.id).as_str())
        .etc();

    Ok(())
}

/// A large context the activity sample saw first has no turn in its key yet: its dismissal still
/// covers it once the index names the turn, and not the next occurrence (#551).
#[laravel::test(app = simulated_app)]
async fn a_large_context_dismissed_before_the_index_named_its_turn_stays_one_occurrence(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let (record, _) = captured_box(&disk).await?;
    let _processes = sandcastle(&record.machine);
    app.tick("t3-attention").await?;
    make_large("s-turns").await?;
    dismiss(&app, &lena, &format!("context:{}:s-turns:-", record.id)).await;
    assert_eq!(count(&app, &lena).await, 0);

    indexed_context("s-turns", 250_000, Some(4)).await?;
    app.travel(11.seconds());
    assert_eq!(count(&app, &lena).await, 0, "the same occurrence, now named");
    app.tick("warnings-sweep").await?;
    let keys: Vec<String> = app::models::WarningDismissal::query()
        .get()
        .await?
        .into_iter()
        .map(|dismissal| dismissal.key)
        .collect();
    assert_eq!(keys, [format!("context:{}:s-turns:4", record.id)]);

    indexed_context("s-turns", 30_000, None).await?;
    indexed_context("s-turns", 250_000, Some(9)).await?;
    app.travel(11.seconds());
    assert_eq!(count(&app, &lena).await, 1, "the next occurrence is new");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn box_stats_gives_each_sessions_context_of_a_running_and_a_deleted_box(app: Application) -> laravel::Result<()> {
    signed_in(&app, &lena()).await?;
    signed_in(&app, &carol()).await?;
    let disk = storage::fake("local")?;
    let (record, capture) = captured_box(&disk).await?;
    let mut deleted = deleted_archive("lena", "kitchen", 9).await?;
    update!(deleted { box_id: Some(90_u64) }).await?;
    keep(&disk, &mut deleted, &turns_and_threads().await).await?;
    index::run(10).await?;
    let processes = process::fake().prevent_stray_processes();

    let live = ok(&app, "lena", "box_stats", json!({"box": record.machine})).await;
    let sessions = live["sessions"].as_array().expect("sessions");
    let keyed: Vec<(&str, &Value)> = sessions
        .iter()
        .map(|session| (session["session"].as_str().unwrap(), &session["thread"]))
        .collect();
    assert_eq!(sessions.len(), 3, "{live}");
    assert!(keyed.contains(&("s-turns", &json!("thr-sub"))), "{keyed:?}");
    assert!(keyed.contains(&(CODEX_KEY, &json!("thr-a"))), "{keyed:?}");
    assert!(keyed.contains(&("s-1", &Value::Null)), "{keyed:?}");
    let turns = sessions.iter().find(|session| session["session"] == "s-turns").unwrap();
    assert_eq!(turns["peak_context_tokens"], 210_005);
    assert_eq!(turns["rebuilds"], 1);
    assert_eq!(turns["as_of"], capture.captured_at.unwrap().to_string());

    let gone = ok(&app, "lena", "box_stats", json!({"box": "B-90"})).await;
    assert_eq!(gone["state"], "deleted");
    assert_eq!(gone["sessions"].as_array().unwrap().len(), 3);

    assert!(
        tool(&app, "carol", "box_stats", json!({"box": record.machine}))
            .await
            .is_err()
    );
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn search_sessions_filters_and_sorts_by_context_with_the_pages_access(app: Application) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    signed_in(&app, &bob()).await?;
    signed_in(&app, &carol()).await?;
    let disk = storage::fake("local")?;
    captured_box(&disk).await?;

    let large = ok(&app, "lena", "search_sessions", json!({"min_peak_context": 200_000})).await;
    assert_eq!(large["total"], 1, "{large}");
    let row = &large["sessions"][0];
    assert_eq!(row["read"]["session"], "s-turns");
    assert_eq!(
        (&row["turns"], &row["context_tokens"], &row["peak_context_tokens"]),
        (&json!(5), &json!(30_005), &json!(210_005))
    );
    assert_eq!(
        (&row["cache_write_tokens"], &row["rebuilds"]),
        (&json!(83_000), &json!(1))
    );
    assert!(close(&row["turn_cost_usd"], 0.697_12 / 5.0));
    assert!(close(&row["over_200k_share"], 98_020.0 / 697_120.0));
    let shared = ok(&app, "lena", "search_sessions", json!({"min_over_200k_share": 0.1})).await;
    assert_eq!(shared["total"], 1);
    assert_eq!(
        ok(&app, "lena", "search_sessions", json!({"min_over_200k_share": 0.2})).await["total"],
        0
    );
    let by_peak = ok(&app, "lena", "search_sessions", json!({"sort": "peak_context"})).await;
    assert_eq!(by_peak["sessions"][0]["read"]["session"], "s-turns");
    let by_share = ok(&app, "lena", "search_sessions", json!({"sort": "over_200k_share"})).await;
    assert_eq!(by_share["sessions"][0]["read"]["session"], "s-turns");

    let web = app
        .get("/stats?min_peak_context=200000&sort=peak_context")
        .with_cookies_from(&lena)
        .await;
    let listing = web.assert_inertia().prop("sessions").expect("sessions").clone();
    assert_eq!(listing["total"], 1);
    assert_eq!(listing["sessions"][0]["id"], row["id"]);

    assert_eq!(
        ok(&app, "bob", "search_sessions", json!({"min_peak_context": 200_000})).await["total"],
        1,
        "a reader sees the running Box's sessions"
    );
    assert_eq!(
        ok(&app, "carol", "search_sessions", json!({"min_peak_context": 0})).await["total"],
        0
    );
    for wrong in [
        json!({"min_over_200k_share": 2}),
        json!({"min_peak_context": -1}),
        json!({"sort": "context"}),
    ] {
        assert!(tool(&app, "lena", "search_sessions", wrong).await.is_err());
    }

    let tools = post(
        &app,
        "jot-mcp-lena",
        "/mcp",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    let tools = tools.json();
    let search = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "search_sessions")
        .expect("search_sessions");
    let properties = &search["inputSchema"]["properties"];
    assert_eq!(properties["min_peak_context"]["type"], "integer");
    assert_eq!(properties["min_over_200k_share"]["maximum"], 1);
    let sorts = properties["sort"]["enum"].as_array().unwrap();
    assert!(sorts.contains(&json!("peak_context")) && sorts.contains(&json!("over_200k_share")));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_statistics_page_lists_rebuilds_and_the_export_carries_turns_for_who_may_see_them(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let bob = signed_in(&app, &bob()).await?;
    let carol = signed_in(&app, &carol()).await?;
    let disk = storage::fake("local")?;
    let (record, _) = captured_box(&disk).await?;
    let rebuilds = |who: &TestResponse, query: &str| {
        let request = app.get(format!("/stats{query}")).with_cookies_from(who);
        async move {
            request
                .await
                .assert_inertia()
                .prop("rebuilds")
                .expect("rebuilds")
                .clone()
        }
    };

    let listed = rebuilds(&lena, "").await;
    assert_eq!(listed["total"], 1, "{listed}");
    let rebuild = &listed["rebuilds"][0];
    assert_eq!(
        rebuild["at"].as_str().unwrap().parse::<Timestamp>().unwrap(),
        "2026-12-20T10:10:01Z".parse::<Timestamp>().unwrap()
    );
    assert_eq!(
        (
            &rebuild["context_tokens"],
            &rebuild["cache_write_tokens"],
            &rebuild["seconds_since_previous"]
        ),
        (&json!(22_005), &json!(22_000), &json!(540))
    );
    assert_eq!(rebuild["agent"], "claude");
    assert_eq!(rebuild["machine"], record.machine.as_str());
    assert_eq!(rebuild["box_id"], record.box_id().to_string());
    assert_eq!(rebuild["href"], format!("/stats/sessions/{}", rebuild["session_id"]));
    assert_eq!(rebuilds(&lena, "?agent=codex").await["total"], 0, "the page's filters");
    assert_eq!(rebuilds(&bob, "").await["total"], 1);
    assert_eq!(rebuilds(&carol, "").await["total"], 0);

    let export = app.get("/stats/sessions/export.jsonl").with_cookies_from(&lena).await;
    let lines: Vec<Value> = export
        .text()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let turns = lines
        .iter()
        .find(|line| line["peak_context_tokens"] == 210_005)
        .expect("the session with turns");
    assert_eq!((&turns["turns"], &turns["rebuilds"]), (&json!(5), &json!(1)));
    assert_eq!(
        turns["rebuild_turns"],
        json!([{"at": rebuild["at"], "context_tokens": 22_005, "cache_write_tokens": 22_000,
            "seconds_since_previous": 540}])
    );
    let csv = app
        .get("/stats/sessions/export.csv")
        .with_cookies_from(&lena)
        .await
        .text();
    let header = csv.lines().next().unwrap();
    assert!(
        header.contains(
            ",notes,prompt_texts,turns,context_tokens,peak_context_tokens,cache_read_tokens,\
         cache_write_tokens,rebuilds,last_turn_cost_usd,turn_cost_usd,over_200k_share,via,"
        ),
        "the turn columns follow prompt_texts, so the columns before them keep their places: {header}"
    );
    // A record's prompt texts may hold commas and line breaks; its last twenty cells hold none.
    assert!(
        csv.lines()
            .skip(1)
            .any(|line| line.rsplit(',').nth(6 + 11) == Some("210005")),
        "{csv}"
    );
    let filters = json!({"via": "t3", "loops": "no", "tested": "unknown", "min_peak_context": 200_000});
    let found = ok(&app, "lena", "search_sessions", filters).await;
    assert_eq!(
        (&found["total"], &found["sessions"][0]["via"]),
        (&json!(1), &json!("t3"))
    );
    let mcp = ok(&app, "lena", "session_export", json!({"min_peak_context": 200_000})).await;
    assert_eq!(mcp["sessions"], 1);
    assert!(mcp["jsonl"].as_str().unwrap().contains("\"rebuild_turns\":[{"));
    assert_eq!(
        app.get("/stats/sessions/export.jsonl")
            .with_cookies_from(&carol)
            .await
            .text(),
        "",
        "another person's sessions are not exported"
    );

    let mut record = BoxRecord::find(record.id).await?.expect("the record");
    update!(record { launcher_token: true }).await?;
    assert_eq!(
        rebuilds(&bob, "").await["total"],
        0,
        "a launcher-alone Box's rebuilds are its launcher's"
    );
    assert_eq!(rebuilds(&lena, "").await["total"], 1);

    Ok(())
}
