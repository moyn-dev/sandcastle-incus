//! "Open in T3" (#424): one click from the Box list opens a Box's T3, already paired.

use app::models::{BoxRecord, Job, JobKind, JobState, User};
use laravel::db;
use laravel::model::create;
use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const PAIRING_TOKEN: &str = "ghu_PairingToken1234567890";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

/// Bob reads `moyn-dev/kitchen` and Carol can write to it; Dave reads only `moyn-dev/secret`.
async fn sign_in(app: &Application, login: &str) -> TestResponse {
    let access = match login {
        "dave" => ("read", "moyn-dev/secret"),
        "carol" => ("write", "moyn-dev/kitchen"),
        _ => ("read", "moyn-dev/kitchen"),
    };
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            access,
            ("issues", "moyn-dev/kitchen#7,moyn-dev/kitchen#9,moyn-dev/secret#1"),
        ])
        .await
}

async fn launched(login: &str, repo: &str, number: u64) -> laravel::Result<()> {
    let user = User::first_where(User::login.eq(login)).await?.expect("signed in");
    let machine = format!("{login}-{repo}-{number}");
    create!(BoxRecord {
        machine: &machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: repo,
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        title: format!("Recorded title {number}"),
        launched_at: laravel::now(),
    })
    .await?;
    create!(Job {
        kind: JobKind::Launch,
        machine: &machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: repo,
        state: JobState::Done,
    })
    .await?;

    Ok(())
}

/// Bob's and Carol's Boxes in `moyn-dev/kitchen`, Dave's in `moyn-dev/secret`.
async fn everyones_boxes(app: &Application) -> laravel::Result<(TestResponse, TestResponse, TestResponse)> {
    let bob = sign_in(app, "bob").await;
    let carol = sign_in(app, "carol").await;
    let dave = sign_in(app, "dave").await;
    launched("bob", "kitchen", 7).await?;
    launched("carol", "kitchen", 9).await?;
    launched("dave", "secret", 1).await?;

    Ok((bob, carol, dave))
}

fn listing(state: &str) -> String {
    let entries: Vec<Value> = ["bob-kitchen-7", "carol-kitchen-9", "dave-secret-1"]
        .iter()
        .map(|name| json!({ "name": name, "kind": "machine", "state": state, "privateIP": "10.0.0.5" }))
        .collect();

    json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
}

fn boxes(state: &str, pairing: impl Into<process::FakeHandler>) -> ProcessFake {
    process::fake()
        .with("sc ls --json *", listing(state))
        .with("sc connect -q *box.sh pair*", pairing)
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes()
}

fn a_link() -> String {
    format!(
        "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\nApp link: t3code://pair?token={PAIRING_TOKEN}\n"
    )
}

/// The `box.sh pair` commands the Kitchen ran.
fn pairings(processes: &ProcessFake) -> Vec<String> {
    processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .filter(|command| command.contains("box.sh pair"))
        .collect()
}

async fn cached_pairing_links() -> laravel::Result<i64> {
    Ok(
        db::query!("SELECT COUNT(*) FROM cache WHERE key LIKE '%pairing-links%'")
            .scalar()
            .await?
            .unwrap_or_default(),
    )
}

#[laravel::test(app = simulated_app)]
async fn open_in_t3_sends_a_writer_to_the_boxs_t3_with_a_short_link_that_nothing_keeps(
    app: Application,
) -> laravel::Result<()> {
    let processes = boxes("running", a_link());
    let (_, carol, _) = everyones_boxes(&app).await?;

    let opened = app.get("/boxes/bob-kitchen-7/t3/open").with_cookies_from(&carol).await;
    opened
        .assert_status(302)
        .assert_header_contains("cache-control", "no-store")
        .assert_session_missing("status");
    assert_eq!(
        opened.header("location"),
        Some(format!("http://10.0.0.5:3773/pair#token={PAIRING_TOKEN}").as_str())
    );

    let ran = pairings(&processes);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(
        ran[0].starts_with(&format!("sc connect -q {PROJECT}/bob-kitchen-7 -- "))
            && ran[0].contains("box.sh pair '2m' 'Kitchen open carol 20")
            && ran[0].contains("Z' 2>&1"),
        "{}",
        ran[0]
    );

    // Nothing keeps the link: no job line, no cache row, no page shows it.
    app.assert_database_count("job_lines", 0).await;
    assert_eq!(cached_pairing_links().await?, 0);
    app.get("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&carol)
        .await
        .assert_dont_see(PAIRING_TOKEN)
        .assert_inertia()
        .equals("links", Value::Null)
        .etc();
    app.get("/boxes?view=others")
        .with_cookies_from(&carol)
        .await
        .assert_dont_see(PAIRING_TOKEN);
    let record = BoxRecord::first_where(BoxRecord::machine.eq("bob-kitchen-7"))
        .await?
        .expect("a Box");
    assert!(record.paired_at.is_some());

    // The launcher opens their own Box the same way.
    let bob = sign_in(&app, "bob").await;
    app.get("/boxes/bob-kitchen-7/t3/open")
        .with_cookies_from(&bob)
        .await
        .assert_status(302)
        .assert_header_contains("cache-control", "no-store");
    assert_eq!(pairings(&processes).len(), 2);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn open_in_t3_refuses_a_reader_and_a_stranger_and_asks_the_box_nothing(app: Application) -> laravel::Result<()> {
    let processes = boxes("running", a_link());
    let (bob, _, dave) = everyones_boxes(&app).await?;

    // Bob reads the repository of Carol's Box and cannot write to it; Dave reads neither.
    app.get("/boxes/carol-kitchen-9/t3/open")
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    app.get("/boxes/bob-kitchen-7/t3/open")
        .with_cookies_from(&dave)
        .await
        .assert_not_found();
    app.get("/boxes/bob-kitchen-7/t3/open").await.assert_redirect();
    assert!(pairings(&processes).is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_gives_no_link_or_is_stopped_returns_to_the_list_with_why(app: Application) -> laravel::Result<()> {
    let _processes = boxes(
        "running",
        process::result().exit_code(3).output(format!(
            "half a link #token={PAIRING_TOKEN}\n!! t3 pair failed (exit 3)\n"
        )),
    );
    let (bob, _, _) = everyones_boxes(&app).await?;

    let refused = app.get("/boxes/bob-kitchen-7/t3/open").with_cookies_from(&bob).await;
    refused.assert_redirect_to("/boxes").assert_session_has(
        "status",
        "bob-kitchen-7 gave no pairing link. Try again; if it fails again, launch the Box again.",
    );
    app.get("/boxes")
        .with_cookies_from(&refused)
        .await
        .assert_dont_see(PAIRING_TOKEN);

    let _processes = boxes("running", "");
    app.get("/boxes/bob-kitchen-7/t3/open")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/boxes")
        .assert_session_has(
            "status",
            "bob-kitchen-7 gave no pairing link. Try again; if it fails again, launch the Box again.",
        );

    let processes = boxes("stopped", a_link());
    app.get("/boxes/bob-kitchen-7/t3/open")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/boxes")
        .assert_session_has("status", "bob-kitchen-7 is not running. Launch it again to start it.");
    assert!(pairings(&processes).is_empty());

    Ok(())
}

/// The pairing sheet still asks for T3's 15 minutes under the launch's label.
#[laravel::test(app = simulated_app)]
async fn the_pairing_sheet_asks_for_the_usual_link(app: Application) -> laravel::Result<()> {
    let processes = boxes("running", a_link());
    let (bob, _, _) = everyones_boxes(&app).await?;

    app.post("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&bob)
        .await
        .assert_session_missing("status");
    let ran = pairings(&processes);
    assert!(ran[0].contains("box.sh pair '15m' 'Kitchen launch' 2>&1"), "{ran:?}");
    assert_eq!(cached_pairing_links().await?, 1);

    Ok(())
}
