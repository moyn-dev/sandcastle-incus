//! The Box card's T3 line (#552): `GET /boxes/{machine}/t3` answers from what the `t3-attention`
//! tick last read, and reaches no Box. The sheet (`?fresh=1`) and `sc` still read the Box.

mod support;

use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;
use support::cli::*;

const LIST: &str = "/boxes/lena-kitchen-7/t3";
const SHEET: &str = "/boxes/lena-kitchen-7/t3?fresh=1";
const PAIRING: &str = "/boxes/lena-kitchen-7/t3/pairing";
const READ: &str = "sc connect -q *bash -s*";
const UNUSED: &str = include_str!("fixtures/t3-unused.txt");

fn with_tick() -> Application {
    kitchen().with_env("KITCHEN_T3_ATTENTION", "true").create()
}

fn listing(state: &str) -> String {
    json!({"listings":[{"path":PROJECT,"entries":[{
        "name":"lena-kitchen-7", "kind":"machine", "state":state, "privateIP":"10.0.0.5"
    }]}]})
    .to_string()
}

fn t3() -> String {
    let devices = json!([{"sessionId":"phone","client":{"label":"T3 app on iPhone","deviceType":"mobile"},
        "connected":true,"issuedAt":"2026-12-10T09:00:00Z","lastConnectedAt":null}]);
    let shell = json!({"threads":[
        {"id":"a","title":"Approve","status":"running","pendingRuntimeRequest":{"kind":"approval"}},
        {"id":"b","title":"Build","status":"running"}
    ]});
    format!("Pairings: []\nDevices: {devices}\nThreads: {shell}\n")
}

/// The tick reads the Box once, with `answer` as what T3 says.
async fn tick(app: &Application, state: &str, answer: process::FakeResult) -> laravel::Result<()> {
    let _box = process::fake()
        .with("sc ls --json *", listing(state))
        .with(READ, answer)
        .prevent_stray_processes();
    app.tick("t3-attention").await
}

/// Nothing may run: the list reaches no Box.
fn nothing() -> ProcessFake {
    process::fake().prevent_stray_processes()
}

async fn launcher(app: &Application) -> laravel::Result<TestResponse> {
    let browser = sign_in(app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    launched_box("lena", "kitchen", 7).await?;
    Ok(browser)
}

#[laravel::test(app = with_tick)]
async fn the_list_answers_from_the_ticks_read_and_runs_no_sc(app: Application) -> laravel::Result<()> {
    let lena = launcher(&app).await?;
    tick(&app, "running", t3().into()).await?;
    let processes = nothing();
    let answer = app.get(LIST).with_cookies_from(&lena).await;
    answer.assert_ok().assert_json(json!({
        "devices":[{"id":"phone","label":"T3 app on iPhone","device_type":"mobile","connected":true,
            "linked_at":"2026-12-10T09:00:00Z","last_active_at":null}],
        "threads":[{"id":"a","title":"Approve","state":"waiting"},{"id":"b","title":"Build","state":"working"}],
        "unused_link":false,"expires_at":null,"stale":false
    }));
    let body: serde_json::Value = answer.json();
    assert!(body["observed_at"].is_string(), "{body}");
    assert!(body.get("links").is_none(), "{body}");
    assert!(processes.ran().is_empty(), "the list ran {:?}", processes.ran());
    Ok(())
}

#[laravel::test(app = with_tick)]
async fn an_old_or_failed_read_answers_stale_with_its_age(app: Application) -> laravel::Result<()> {
    let lena = launcher(&app).await?;
    tick(&app, "running", t3().into()).await?;
    let first: serde_json::Value = app.get(LIST).with_cookies_from(&lena).await.assert_ok().json();

    app.travel(46.seconds());
    let _processes = nothing();
    let old: serde_json::Value = app.get(LIST).with_cookies_from(&lena).await.assert_ok().json();
    assert_eq!(old["stale"], true);
    assert_eq!(old["observed_at"], first["observed_at"]);
    assert!(old["age_seconds"].as_i64().is_some_and(|age| age >= 46), "{old}");
    assert_eq!(old["unused_link"], false);
    drop(_processes);

    tick(&app, "running", process::result().exit_code(1)).await?;
    let _processes = nothing();
    let failed: serde_json::Value = app.get(LIST).with_cookies_from(&lena).await.assert_ok().json();
    assert_eq!(failed["stale"], true, "T3 did not answer the tick");
    assert_eq!(failed["observed_at"], first["observed_at"]);
    assert_eq!(failed["threads"], first["threads"]);
    assert_eq!(failed["unused_link"], false);
    Ok(())
}

#[laravel::test(app = with_tick)]
async fn a_stale_read_gives_no_unused_links_countdown(app: Application) -> laravel::Result<()> {
    let lena = launcher(&app).await?;
    let box_ = process::fake()
        .with("sc ls --json *", listing("running"))
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=sheet-secret\n\
             App link: t3code://pair?token=sheet-secret\n",
        )
        .with(READ, UNUSED)
        .prevent_stray_processes();
    app.post(PAIRING)
        .with_cookies_from(&lena)
        .json(json!({}))
        .await
        .assert_no_content();
    app.tick("t3-attention").await?;
    drop(box_);

    let _processes = nothing();
    let fresh: serde_json::Value = app.get(LIST).with_cookies_from(&lena).await.assert_ok().json();
    assert_eq!(fresh["unused_link"], true, "{fresh}");
    assert_eq!(fresh["age_seconds"], 0, "{fresh}");

    app.travel(46.seconds());
    let old: serde_json::Value = app.get(LIST).with_cookies_from(&lena).await.assert_ok().json();
    assert_eq!(old["stale"], true);
    assert_eq!(old["unused_link"], false, "{old}");
    assert_eq!(old["expires_at"], serde_json::Value::Null, "{old}");
    drop(_processes);

    tick(&app, "running", process::result().exit_code(1)).await?;
    let _processes = nothing();
    let failed: serde_json::Value = app.get(LIST).with_cookies_from(&lena).await.assert_ok().json();
    assert_eq!(failed["stale"], true, "T3 did not answer the tick");
    assert_eq!(failed["unused_link"], false, "{failed}");
    assert_eq!(failed["expires_at"], serde_json::Value::Null, "{failed}");
    Ok(())
}

#[laravel::test(app = with_tick)]
async fn without_a_read_the_list_is_unavailable_and_a_stopped_box_is_off(app: Application) -> laravel::Result<()> {
    let lena = launcher(&app).await?;
    let processes = nothing();
    app.get(LIST).with_cookies_from(&lena).await.assert_status(503);
    drop(processes);

    tick(&app, "running", process::result().exit_code(1)).await?;
    let processes = nothing();
    app.get(LIST).with_cookies_from(&lena).await.assert_status(503);
    drop(processes);

    tick(&app, "stopped", "".into()).await?;
    let processes = nothing();
    app.get(LIST).with_cookies_from(&lena).await.assert_status(409);
    assert!(processes.ran().is_empty());
    Ok(())
}

#[laravel::test(app = with_tick)]
async fn the_unused_link_comes_from_the_ticks_pairings_for_its_creator_alone(app: Application) -> laravel::Result<()> {
    let lena = launcher(&app).await?;
    let box_ = process::fake()
        .with("sc ls --json *", listing("running"))
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=sheet-secret\n\
             App link: t3code://pair?token=sheet-secret\n",
        )
        .with(READ, UNUSED)
        .with("sc connect -q * -- *t3 auth * revoke *", "")
        .prevent_stray_processes();
    app.post(PAIRING)
        .with_cookies_from(&lena)
        .json(json!({}))
        .await
        .assert_no_content();
    app.tick("t3-attention").await?;
    drop(box_);

    let processes = nothing();
    app.get(LIST)
        .with_cookies_from(&lena)
        .await
        .assert_ok()
        .assert_dont_see("sheet-secret")
        .assert_json(json!({"unused_link":true,"expires_at":"2099-01-01T10:15:00Z"}));
    let wren = sign_in(&app, &Person::new("wren").writes("moyn-dev/kitchen")).await;
    app.get(LIST)
        .with_cookies_from(&wren)
        .await
        .assert_ok()
        .assert_json(json!({"unused_link":false,"expires_at":null}));
    assert!(processes.ran().is_empty());
    drop(processes);

    // A revoke reads the Box; the card stops counting the link down before the next tick.
    let _box = process::fake()
        .with("sc ls --json *", listing("running"))
        .with(READ, UNUSED)
        .with("sc connect -q * -- *t3 auth * revoke *", "")
        .prevent_stray_processes();
    app.delete(PAIRING)
        .with_cookies_from(&lena)
        .json(json!({}))
        .await
        .assert_no_content();
    app.get(LIST)
        .with_cookies_from(&lena)
        .await
        .assert_ok()
        .assert_json(json!({"unused_link":false,"expires_at":null}));
    Ok(())
}

#[laravel::test(app = with_tick)]
async fn the_sheet_still_reads_the_box(app: Application) -> laravel::Result<()> {
    let lena = launcher(&app).await?;
    tick(&app, "running", t3().into()).await?;
    let processes = process::fake()
        .with("sc ls --json *", listing("running"))
        .with(READ, "Pairings: []\nDevices: []\nThreads: {\"threads\":[]}\n")
        .prevent_stray_processes();
    let sheet: serde_json::Value = app.get(SHEET).with_cookies_from(&lena).await.assert_ok().json();
    assert_eq!(sheet["threads"], json!([]), "the Box's own answer, not the tick's");
    assert!(
        sheet.get("stale").is_none() && sheet.get("observed_at").is_none(),
        "{sheet}"
    );
    assert_eq!(
        processes
            .ran()
            .iter()
            .filter(|p| p.command().starts_with("sc connect "))
            .count(),
        1
    );
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_the_tick_the_list_reads_the_box(app: Application) -> laravel::Result<()> {
    let lena = launcher(&app).await?;
    let processes = process::fake()
        .with("sc ls --json *", listing("running"))
        .with(READ, t3())
        .prevent_stray_processes();
    let list: serde_json::Value = app.get(LIST).with_cookies_from(&lena).await.assert_ok().json();
    assert_eq!(list["threads"].as_array().map(Vec::len), Some(2));
    assert!(list.get("stale").is_none(), "{list}");
    processes.assert_ran_where(|p| p.command().starts_with("sc connect "));
    Ok(())
}
