//! `sc kitchen cleanup show`, `set-mode` and `run` (#302, slice 8): the same Cleanup the page
//! shows and changes, for the same people.

mod support;

use app::actions::cleanup;
use app::jobs::RunCleanup;
use app::models::{Activity, BoxWatch, CleanupMode, CleanupRun, RunState};
use laravel::model::create;
use laravel::queue;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

fn admin_app(mode: &'static str) -> Application {
    kitchen()
        .with_env("KITCHEN_ADMINS", "ada")
        .with_env("KITCHEN_CLEANUP", mode)
        .create()
}

fn reporting_app() -> Application {
    admin_app("report")
}

fn off_app() -> Application {
    admin_app("off")
}

fn machines_of(answer: &Value) -> Vec<String> {
    answer["boxes"]
        .as_array()
        .expect("boxes")
        .iter()
        .map(|row| row["machine"].as_str().expect("a machine").to_owned())
        .collect()
}

#[laravel::test(app = reporting_app)]
async fn show_names_the_boxes_the_page_names(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let lena = Person::new("lena").writes("moyn-dev/kitchen");
    let otto = Person::new("otto").writes("moyn-dev/vault");
    let lena_token = cli_token(&app, &lena).await;
    sign_in(&app, &otto).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let (hidden, _) = launched_box("otto", "vault", 1).await?;
    machines
        .lock()
        .unwrap()
        .extend([record.machine.clone(), hidden.machine.clone()]);
    let rita = Person::new("rita").reads("moyn-dev/kitchen");
    let rita_token = cli_token(&app, &rita).await;

    let answer = get(&app, &rita_token, "/api/cli/cleanup").await;
    answer
        .assert_ok()
        .assert_json_path("mode", "report")
        .assert_json_path("can_administer", false)
        .assert_json_path("running", false)
        .assert_json_path("rules.idle_days", "3")
        .assert_json_path("sandcastle_error", Value::Null);
    let answer: Value = answer.json();
    assert_eq!(machines_of(&answer), vec!["lena-kitchen-7"]);
    for key in ["mode_set_by", "mode_set_at", "runs"] {
        assert!(answer.get(key).is_some(), "{key} is missing from {answer}");
    }
    let browser = sign_in(&app, &rita).await;
    app.get("/cleanup")
        .with_cookies_from(&browser)
        .await
        .assert_inertia()
        .has_count("boxes", 1)
        .equals("boxes.0.machine", "lena-kitchen-7")
        .etc();

    drop_grant(&rita_token).await?;
    let without_grant: Value = get(&app, &rita_token, "/api/cli/cleanup").await.assert_ok().json();
    assert!(machines_of(&without_grant).is_empty(), "{without_grant}");

    drop_grant(&lena_token).await?;
    let own: Value = get(&app, &lena_token, "/api/cli/cleanup").await.assert_ok().json();
    assert_eq!(machines_of(&own), vec!["lena-kitchen-7"]);

    let ada = cli_token(&app, &Person::new("ada").reads("moyn-dev/other")).await;
    let admins: Value = get(&app, &ada, "/api/cli/cleanup").await.assert_ok().json();
    assert_eq!(admins["can_administer"], json!(true));
    assert!(machines_of(&admins).is_empty(), "{admins}");

    Ok(())
}

#[laravel::test(app = off_app)]
async fn only_a_kitchen_admin_sets_the_mode(app: Application) -> laravel::Result<()> {
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    let ada = cli_token(&app, &Person::new("ada").reads("moyn-dev/other")).await;

    put(&app, &rita, "/api/cli/cleanup/mode", json!({ "mode": "act" }))
        .await
        .assert_status(403)
        .assert_json_path("error", "Only a Kitchen admin may change Cleanup's mode or run it.");
    app.assert_database_count("kitchen_settings", 0).await;

    for body in [json!({ "mode": "loud" }), json!({}), json!({ "mode": 3 })] {
        put(&app, &ada, "/api/cli/cleanup/mode", body)
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "error": "The mode is off, report or act.", "field": "mode" }));
    }
    assert_eq!(cleanup::mode().await?, CleanupMode::Off);

    drop_grant(&ada).await?;
    put(&app, &ada, "/api/cli/cleanup/mode", json!({ "mode": "act" }))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "mode": "act" }));
    assert_eq!(cleanup::mode().await?, CleanupMode::Act);
    get(&app, &ada, "/api/cli/cleanup")
        .await
        .assert_json_path("mode", "act")
        .assert_json_path("mode_set_by", "ada");

    Ok(())
}

#[laravel::test(app = off_app)]
async fn a_kitchen_admin_starts_a_run_and_hears_how_it_started(app: Application) -> laravel::Result<()> {
    let jobs = queue::fake().only::<RunCleanup>();
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    let ada = cli_token(&app, &Person::new("ada").reads("moyn-dev/other")).await;

    post(&app, &rita, "/api/cli/cleanup/runs", json!({}))
        .await
        .assert_status(403);
    post(&app, &ada, "/api/cli/cleanup/runs", json!({}))
        .await
        .assert_status(202)
        .assert_exact_json(json!({ "started": "off" }));
    jobs.assert_pushed_times::<RunCleanup>(0);

    put(&app, &ada, "/api/cli/cleanup/mode", json!({ "mode": "report" }))
        .await
        .assert_ok();
    drop_grant(&ada).await?;
    post(&app, &ada, "/api/cli/cleanup/runs", json!({}))
        .await
        .assert_status(202)
        .assert_exact_json(json!({ "started": "run" }));
    jobs.assert_pushed_times::<RunCleanup>(1);
    let run = cleanup::running().await?.expect("a run");
    assert_eq!((run.mode, run.state), (CleanupMode::Report, RunState::Running));

    post(&app, &ada, "/api/cli/cleanup/runs", json!({}))
        .await
        .assert_status(202)
        .assert_exact_json(json!({ "started": "busy" }));
    jobs.assert_pushed_times::<RunCleanup>(1);
    assert_eq!(CleanupRun::query().count().await?, 1);

    Ok(())
}

async fn unreadable_watch(machine: &str) -> laravel::Result<BoxWatch> {
    create!(BoxWatch {
        machine: machine,
        running: false,
        activity: Activity::Unknown,
        unreadable_count: 3_u32,
        unreadable_why: Some("T3 did not answer.".to_owned()),
        unreadable_at: laravel::now(),
        observed_at: laravel::now(),
    })
    .await
}

async fn unreadable_count(machine: &str) -> laravel::Result<u32> {
    Ok(BoxWatch::first_where(BoxWatch::machine.eq(machine))
        .await?
        .expect("a watch")
        .unreadable_count)
}

#[laravel::test(app = reporting_app)]
async fn a_kitchen_admin_has_cleanup_ask_a_box_again_that_cleanup_names_to_them(
    app: Application,
) -> laravel::Result<()> {
    let jobs = queue::fake().only::<RunCleanup>();
    sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    unreadable_watch(&record.machine).await?;
    let path = format!("/api/cli/cleanup/boxes/{}/runs", record.machine);

    let writer = cli_token(&app, &Person::new("wanda").writes("moyn-dev/kitchen")).await;
    post(&app, &writer, &path, json!({})).await.assert_status(403);
    let stranger_admin = cli_token(&app, &Person::new("ada").reads("moyn-dev/other")).await;
    post(&app, &stranger_admin, &path, json!({})).await.assert_status(404);
    assert_eq!(unreadable_count(&record.machine).await?, 3);

    let ada = cli_token(&app, &Person::new("ada").reads("moyn-dev/kitchen")).await;
    post(&app, &ada, "/api/cli/cleanup/boxes/nobody-nothing-1/runs", json!({}))
        .await
        .assert_status(404);
    post(&app, &ada, &path, json!({}))
        .await
        .assert_status(202)
        .assert_exact_json(json!({ "started": "run" }));
    assert_eq!(unreadable_count(&record.machine).await?, 0);
    jobs.assert_pushed_times::<RunCleanup>(1);

    unreadable_watch_again(&record.machine).await?;
    drop_grant(&ada).await?;
    post(&app, &ada, &path, json!({})).await.assert_status(404);
    assert_eq!(unreadable_count(&record.machine).await?, 2);

    Ok(())
}

async fn unreadable_watch_again(machine: &str) -> laravel::Result<()> {
    laravel::model::update!(BoxWatch::query().filter(BoxWatch::machine.eq(machine)) {
        unreadable_count: 2_u32,
    })
    .await?;

    Ok(())
}
