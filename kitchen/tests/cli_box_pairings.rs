mod support;

use app::models::{BoxRecord, Job, JobKind, JobState};
use laravel::model::create;
use laravel::process::{self, FakeResult, ProcessFake};
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const PAIRING_TOKEN: &str = "pairing-secret-4f2a";

fn listing(state: &str) -> String {
    json!({ "listings": [{ "path": PROJECT, "entries": [
        { "name": "lena-kitchen-7", "kind": "machine", "state": state, "privateIP": "10.0.0.5" }
    ] }] })
    .to_string()
}

/// `sc ls` lists lena's Box in `state`, and `box.sh pair` on it answers `pair`.
fn box_sc(state: &str, pair: FakeResult) -> ProcessFake {
    process::fake()
        .with("sc ls --json *", listing(state))
        .with("sc connect -q *box.sh pair*", pair)
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes()
}

fn pairs() -> FakeResult {
    process::result().output(format!(
        "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\nApp link: t3code://pair?token={PAIRING_TOKEN}\n"
    ))
}

fn pairings_asked(processes: &ProcessFake) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains("box.sh pair"))
        .count()
}

async fn lenas_box(app: &Application) -> laravel::Result<String> {
    sign_in(app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    launched_box("lena", "kitchen", 7).await?;

    Ok(cli_token(app, &Person::new("lena").writes("moyn-dev/kitchen")).await)
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_gets_a_new_pairing_link_kept_for_them_alone(app: Application) -> laravel::Result<()> {
    let processes = box_sc("running", pairs());
    let lena = lenas_box(&app).await?;
    drop_grant(&lena).await?;

    let asked = post(&app, &lena, "/api/cli/boxes/lena-kitchen-7/pairing", json!({})).await;
    asked.assert_created().assert_exact_json(json!({
        "pairing_url": format!("http://10.0.0.5:3773/pair#token={PAIRING_TOKEN}"),
        "app_link": format!("t3code://pair?token={PAIRING_TOKEN}"),
        "minutes_left": 15,
    }));
    processes.assert_ran_where(|process| {
        process
            .command()
            .starts_with(&format!("sc connect -q {PROJECT}/lena-kitchen-7 -- "))
            && process.command().contains("box.sh pair")
    });
    let record = BoxRecord::first_where(BoxRecord::machine.eq("lena-kitchen-7"))
        .await?
        .expect("a Box");
    assert!(record.paired_at.is_some(), "the Box notes the pairing");
    app.assert_database_count("job_lines", 0).await;

    // The page shows lena the link sc asked for, and nobody else.
    let browser = sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    app.get("/boxes/lena-kitchen-7/pairing")
        .with_cookies_from(&browser)
        .await
        .assert_inertia()
        .equals("links.app_link", format!("t3code://pair?token={PAIRING_TOKEN}"))
        .etc();
    let wren = Person::new("wren").writes("moyn-dev/kitchen");
    let browser = sign_in(&app, &wren).await;
    app.get("/boxes/lena-kitchen-7/pairing")
        .with_cookies_from(&browser)
        .await
        .assert_dont_see(PAIRING_TOKEN)
        .assert_inertia()
        .equals("links", Value::Null)
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_writer_pairs_and_a_reader_or_stranger_finds_no_box(app: Application) -> laravel::Result<()> {
    let processes = box_sc("running", pairs());
    lenas_box(&app).await?;
    let wren = cli_token(&app, &Person::new("wren").writes("moyn-dev/kitchen")).await;
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    let sam = cli_token(&app, &Person::new("sam")).await;

    post(&app, &wren, "/api/cli/boxes/lena-kitchen-7/pairing", json!({}))
        .await
        .assert_created();
    for token in [&rita, &sam] {
        post(&app, token, "/api/cli/boxes/lena-kitchen-7/pairing", json!({}))
            .await
            .assert_not_found();
    }
    post(&app, &wren, "/api/cli/boxes/nobody-nothing-1/pairing", json!({}))
        .await
        .assert_not_found();

    drop_grant(&wren).await?;
    post(&app, &wren, "/api/cli/boxes/lena-kitchen-7/pairing", json!({}))
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));
    assert_eq!(pairings_asked(&processes), 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stopped_box_is_a_conflict_and_is_not_asked(app: Application) -> laravel::Result<()> {
    let processes = box_sc("stopped", pairs());
    let lena = lenas_box(&app).await?;

    post(&app, &lena, "/api/cli/boxes/lena-kitchen-7/pairing", json!({}))
        .await
        .assert_status(409)
        .assert_exact_json(json!({ "error": "lena-kitchen-7 is not running. Launch it again to start it." }));
    assert_eq!(pairings_asked(&processes), 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_with_an_unfinished_job_names_the_job(app: Application) -> laravel::Result<()> {
    let processes = box_sc("running", pairs());
    let lena = lenas_box(&app).await?;
    let launcher = user("lena").await?;
    let running = create!(Job {
        kind: JobKind::Launch,
        machine: "lena-kitchen-7",
        user_id: launcher.id,
        owner: ORG,
        repo: "kitchen",
        state: JobState::Running,
        started_at: laravel::now(),
    })
    .await?;

    post(&app, &lena, "/api/cli/boxes/lena-kitchen-7/pairing", json!({}))
        .await
        .assert_status(409)
        .assert_exact_json(json!({
            "error": "lena-kitchen-7 has an unfinished launch. Ask for a pairing link when it has ended.",
            "job": running.id,
            "kind": "launch",
        }));
    assert_eq!(pairings_asked(&processes), 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_prints_no_link_is_a_bad_gateway_that_shows_none_of_its_output(
    app: Application,
) -> laravel::Result<()> {
    let _processes = box_sc(
        "running",
        process::result().exit_code(3).output(format!(
            "half a link #token={PAIRING_TOKEN}\n!! t3 pair failed (exit 3)\n"
        )),
    );
    let lena = lenas_box(&app).await?;

    post(&app, &lena, "/api/cli/boxes/lena-kitchen-7/pairing", json!({}))
        .await
        .assert_status(502)
        .assert_exact_json(json!({
            "error": "lena-kitchen-7 gave no pairing link. Try again; if it fails again, launch the Box again."
        }));
    let record = BoxRecord::first_where(BoxRecord::machine.eq("lena-kitchen-7"))
        .await?
        .expect("a Box");
    assert!(record.paired_at.is_none());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn sandcastle_that_does_not_answer_is_unavailable(app: Application) -> laravel::Result<()> {
    let processes = process::fake()
        .with(
            "sc ls --json *",
            process::result().exit_code(1).error_output("no remote"),
        )
        .with("sc connect -q *box.sh pair*", pairs())
        .prevent_stray_processes();
    let lena = lenas_box(&app).await?;

    post(&app, &lena, "/api/cli/boxes/lena-kitchen-7/pairing", json!({}))
        .await
        .assert_status(503)
        .assert_exact_json(json!({
            "error": "Sandcastle did not answer, so no pairing link was asked for. Try again."
        }));
    assert_eq!(pairings_asked(&processes), 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_older_box_must_still_list_the_link_before_sc_can_print_it(app: Application) -> laravel::Result<()> {
    let output = format!(
        "Pairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\nApp link: t3code://pair?token={PAIRING_TOKEN}\nExpires: 2099-01-01T10:15:00Z\n"
    );
    let _processes = process::fake()
        .with("sc ls --json *", listing("running"))
        .with("sc connect -q *box.sh pair*", output)
        .with(
            "sc connect -q *bash -s*",
            process::sequence([
                include_str!("fixtures/t3-unused.txt"),
                "Pairings: []\nDevices: []\nThreads: {\"threads\":[]}\n",
            ]),
        )
        .prevent_stray_processes();
    let lena = lenas_box(&app).await?;
    let route = "/api/cli/boxes/lena-kitchen-7/pairing";
    post(&app, &lena, route, json!({})).await.assert_created();
    post(&app, &lena, route, json!({}))
        .await
        .assert_status(502)
        .assert_dont_see(PAIRING_TOKEN);
    Ok(())
}
