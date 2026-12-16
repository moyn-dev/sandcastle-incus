mod support;

use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

const LIST: &str = "/boxes/lena-kitchen-7/t3";
const SHEET: &str = "/boxes/lena-kitchen-7/t3?fresh=1";
const PAIRING: &str = "/boxes/lena-kitchen-7/t3/pairing";
const CLI: &str = "/api/cli/boxes/lena-kitchen-7/t3";
const READ: &str = "sc connect -q *bash -s*";
const UNUSED: &str = include_str!("fixtures/t3-unused.txt");
const EMPTY: &str = "Pairings: []\nDevices: []\nThreads: {\"threads\":[]}\n";

fn project(state: &str) -> ProcessFake {
    let listing = json!({"listings":[{"path":PROJECT,"entries":[{
        "name":"lena-kitchen-7", "kind":"machine", "state":state, "privateIP":"10.0.0.5"
    }]}]});
    process::fake().with("sc ls --json *", listing.to_string())
}

fn pairing_project() -> ProcessFake {
    project("running")
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=sheet-secret\n\
             App link: t3code://pair?token=sheet-secret\n",
        )
        .with(READ, UNUSED)
        .with("sc connect -q * -- *t3 auth * revoke *", "")
        .prevent_stray_processes()
}

async fn launcher(app: &Application) -> laravel::Result<TestResponse> {
    let browser = sign_in(app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    launched_box("lena", "kitchen", 7).await?;
    Ok(browser)
}

#[laravel::test(app = simulated_app)]
async fn the_list_reuses_one_read_and_the_cli_asks_again_without_links(app: Application) -> laravel::Result<()> {
    let devices = json!([
        {"sessionId":"phone","client":{"label":"T3 app on iPhone","deviceType":"mobile","ipAddress":"10.0.0.1"},
         "connected":true,"issuedAt":"2026-12-10T09:00:00Z","lastConnectedAt":null},
        {"sessionId":"laptop","client":{"label":"Chrome on Linux","deviceType":"desktop"},
         "connected":false,"issuedAt":"2026-12-09T09:00:00Z","lastConnectedAt":"2026-12-10T12:00:00Z"},
        {"sessionId":"internal","client":{"label":"Kitchen cleanup"},"connected":false,"issuedAt":"2026-12-10T09:00:00Z"}
    ]);
    let shell = json!({"threads":[
        {"id":"a","title":"Approve","status":"running","pendingRuntimeRequest":{"kind":"approval","blocking":true}},
        {"id":"b","title":"Build","status":"running"},
        {"id":"c","title":"Done","status":"completed","settledAt":null}
    ]});
    let live = format!("Pairings: []\nDevices: {devices}\nThreads: {shell}\n");
    let processes = project("running")
        .with(READ, process::sequence([live, EMPTY.to_owned()]))
        .prevent_stray_processes();
    let lena = launcher(&app).await?;
    for _ in 0..2 {
        app.get(LIST)
            .with_cookies_from(&lena)
            .await
            .assert_ok()
            .assert_exact_json(json!({
                "devices":[
                    {"id":"phone","label":"T3 app on iPhone","device_type":"mobile","connected":true,
                     "linked_at":"2026-12-10T09:00:00Z","last_active_at":null},
                    {"id":"laptop","label":"Chrome on Linux","device_type":"desktop","connected":false,
                     "linked_at":"2026-12-09T09:00:00Z","last_active_at":"2026-12-10T12:00:00Z"}
                ],
                "threads":[
                    {"id":"a","title":"Approve","state":"waiting"},
                    {"id":"b","title":"Build","state":"working"},
                    {"id":"c","title":"Done","state":"settled"}
                ],
                "unused_link":false,"expires_at":null
            }));
    }
    assert_eq!(
        processes
            .ran()
            .iter()
            .filter(|p| p.command().starts_with("sc connect "))
            .count(),
        1
    );
    let token = cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    get(&app, &token, CLI).await.assert_ok().assert_exact_json(json!({
        "devices":[],"threads":[],"unused_link":false,"expires_at":null
    }));
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn only_the_creator_sees_the_link_and_only_until_it_is_used(app: Application) -> laravel::Result<()> {
    let processes = pairing_project();
    let lena = launcher(&app).await?;
    app.post(PAIRING)
        .with_cookies_from(&lena)
        .json(json!({}))
        .await
        .assert_no_content();
    app.get(SHEET)
        .with_cookies_from(&lena)
        .await
        .assert_ok()
        .assert_json(json!({
            "unused_link":true, "links":{"pairing_url":"http://10.0.0.5:3773/pair#token=sheet-secret",
            "app_link":"t3code://pair?token=sheet-secret","minutes_left":15}
        }));
    app.get(LIST)
        .with_cookies_from(&lena)
        .await
        .assert_ok()
        .assert_dont_see("sheet-secret")
        .assert_json_missing_path("links");
    let token = cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    get(&app, &token, CLI)
        .await
        .assert_ok()
        .assert_dont_see("sheet-secret")
        .assert_json_missing_path("links")
        .assert_json(json!({"unused_link":true,"expires_at":"2099-01-01T10:15:00Z"}));
    let writer = sign_in(&app, &Person::new("wren").writes("moyn-dev/kitchen")).await;
    app.get(SHEET)
        .with_cookies_from(&writer)
        .await
        .assert_ok()
        .assert_dont_see("sheet-secret")
        .assert_json(json!({"links":null}));
    app.delete(PAIRING)
        .with_cookies_from(&writer)
        .json(json!({}))
        .await
        .assert_not_found();
    drop(processes);
    let _used = project("running").with(READ, EMPTY).prevent_stray_processes();
    app.get(SHEET)
        .with_cookies_from(&lena)
        .await
        .assert_ok()
        .assert_dont_see("sheet-secret")
        .assert_json(json!({"unused_link":false,"expires_at":null,"links":null}));
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn revoke_and_disconnect_name_the_pairing_and_device_on_the_box(app: Application) -> laravel::Result<()> {
    let processes = pairing_project();
    let lena = launcher(&app).await?;
    app.post(PAIRING)
        .with_cookies_from(&lena)
        .json(json!({}))
        .await
        .assert_no_content();
    app.delete(PAIRING)
        .with_cookies_from(&lena)
        .json(json!({}))
        .await
        .assert_no_content();
    app.delete(format!("{LIST}/sessions/phone"))
        .with_cookies_from(&lena)
        .json(json!({}))
        .await
        .assert_no_content();
    let token = cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    delete(&app, &token, &format!("{CLI}/sessions/laptop"))
        .await
        .assert_no_content();
    for target in [
        "pairing revoke pair-123",
        "session revoke phone",
        "session revoke laptop",
    ] {
        processes.assert_ran_where(|process| {
            process
                .command()
                .starts_with(&format!("sc connect -q {PROJECT}/lena-kitchen-7 -- "))
                && process.command().contains(&format!("t3 auth {target}"))
        });
    }
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_reader_can_see_the_box_but_cannot_reach_t3(app: Application) -> laravel::Result<()> {
    let processes = project("running").prevent_stray_processes();
    launcher(&app).await?;
    let reader = sign_in(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    app.get("/boxes?view=others")
        .with_cookies_from(&reader)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("boxes.0.machine", "lena-kitchen-7")
        .etc();
    for path in [LIST, SHEET] {
        app.get(path).with_cookies_from(&reader).await.assert_not_found();
    }
    app.post(PAIRING)
        .with_cookies_from(&reader)
        .json(json!({}))
        .await
        .assert_not_found();
    app.delete(PAIRING)
        .with_cookies_from(&reader)
        .json(json!({}))
        .await
        .assert_not_found();
    app.delete(format!("{LIST}/sessions/phone"))
        .with_cookies_from(&reader)
        .json(json!({}))
        .await
        .assert_not_found();
    assert!(!processes.ran().iter().any(|p| p.command().starts_with("sc connect ")));
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_list_never_starts_a_stopped_box(app: Application) -> laravel::Result<()> {
    let processes = project("stopped").prevent_stray_processes();
    let lena = launcher(&app).await?;
    for path in [LIST, SHEET] {
        app.get(path).with_cookies_from(&lena).await.assert_status(409);
    }
    assert!(!processes.ran().iter().any(|p| p.command().starts_with("sc connect ")));
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_unanswered_read_is_unavailable_and_does_not_echo_output(app: Application) -> laravel::Result<()> {
    let _processes = project("running")
        .with(
            READ,
            process::result()
                .exit_code(1)
                .output("private-output")
                .error_output("private-error"),
        )
        .prevent_stray_processes();
    let lena = launcher(&app).await?;
    app.get(SHEET)
        .with_cookies_from(&lena)
        .await
        .assert_status(503)
        .assert_dont_see("private-output")
        .assert_dont_see("private-error");
    Ok(())
}
