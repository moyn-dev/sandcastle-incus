//! A running Box's CPU and memory on the Box list (#423): the sampler, its history, and what
//! `/boxes/{machine}/status` answers from the samples.

use app::actions::box_usage;
use app::models::{BoxRecord, BoxUsageSample, User};
use laravel::model::create;
use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const GIB: i64 = 1 << 30;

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

async fn sign_in(app: &Application, login: &str) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            ("write", "moyn-dev/kitchen"),
            ("issues", "moyn-dev/kitchen#7,moyn-dev/kitchen#8"),
        ])
        .await
}

async fn boxed(login: &str, number: u64) -> laravel::Result<String> {
    let user = User::first_where(User::login.eq(login)).await?.expect("signed in");
    let machine = format!("{login}-kitchen-{number}");
    create!(BoxRecord {
        machine: &machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        title: format!("Recorded title {number}"),
        launched_at: laravel::now(),
    })
    .await?;

    Ok(machine)
}

fn running(name: &str, cpu_ns: i64, memory_bytes: i64) -> Value {
    json!({
        "name": name,
        "state": "running",
        "cpuUsageNs": cpu_ns,
        "cpuAllowanceNs": 2_000_000_000_i64,
        "memoryUsageBytes": memory_bytes,
        "memoryPeakBytes": memory_bytes,
        "memoryLimitBytes": 4 * GIB,
    })
}

fn stopped(name: &str) -> Value {
    json!({ "name": name, "state": "stopped" })
}

/// `sc stats` of the Launch Project answers `answers` in turn.
fn sc_stats(answers: Vec<process::FakeResult>) -> ProcessFake {
    process::fake()
        .with("sc stats --project boxes --json", process::sequence(answers))
        .prevent_stray_processes()
}

fn stats(instances: Value) -> process::FakeResult {
    process::result().output(instances.to_string())
}

fn sc_fails() -> process::FakeResult {
    process::result()
        .error_output("the remote did not answer\n")
        .exit_code(1)
}

async fn machines_sampled() -> laravel::Result<Vec<String>> {
    BoxUsageSample::query()
        .order_by(BoxUsageSample::machine)
        .pluck(BoxUsageSample::machine)
        .await
}

#[laravel::test(app = simulated_app)]
async fn a_sample_keeps_one_row_for_each_running_box_with_a_record(app: Application) -> laravel::Result<()> {
    sign_in(&app, "bob").await;
    sign_in(&app, "carol").await;
    let bob_machine = boxed("bob", 7).await?;
    let carol_machine = boxed("carol", 9).await?;
    let mut bob_reading = running(&bob_machine, 3_637_691_016, 70 * 1024 * 1024);
    bob_reading["processes"] = json!(42);
    bob_reading["diskReadBytes"] = json!(1000);
    bob_reading["networkRxBytes"] = json!(2000);
    let processes = sc_stats(vec![stats(json!([
        bob_reading,
        stopped("bob-kitchen-8"),
        running(&carol_machine, 1_000, GIB),
        running("ghost-kitchen-1", 1_000, GIB),
    ]))]);

    box_usage::sample().await?;

    processes.assert_ran_times("sc stats --project boxes --json", 1);
    assert_eq!(machines_sampled().await?, [bob_machine.clone(), carol_machine]);
    let rows = BoxUsageSample::all().await?;
    assert_eq!(rows[0].sampled_at, rows[1].sampled_at);
    let bob = rows.iter().find(|row| row.machine == bob_machine).expect("bob's row");
    let record = BoxRecord::first_where(BoxRecord::machine.eq(&bob_machine))
        .await?
        .expect("record");
    assert_eq!(bob.box_id, Some(record.id));
    assert_eq!(bob.minutes, 1);
    assert_eq!(bob.cpu_ns, 3_637_691_016);
    assert_eq!(bob.cpu_allowance_ns, 2_000_000_000);
    assert_eq!(bob.memory_bytes, 70 * 1024 * 1024);
    assert_eq!(bob.memory_limit_bytes, 4 * GIB);
    assert_eq!(bob.memory_min_bytes, Some(70 * 1024 * 1024));
    assert_eq!(bob.memory_peak_bytes, Some(70 * 1024 * 1024));
    assert_eq!(bob.processes, Some(42));
    assert_eq!(bob.disk_read_bytes, Some(1000));
    assert_eq!(bob.disk_write_bytes, None);
    assert_eq!(bob.net_rx_bytes, Some(2000));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_status_reads_only_the_last_hour(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", 7).await?;
    let _processes = sc_stats(vec![
        stats(json!([running(&machine, 0, GIB)])),
        stats(json!([running(&machine, 60_000_000_000, GIB)])),
    ]);
    app.freeze_second();
    box_usage::sample().await?;
    app.travel(61.minutes());
    box_usage::sample().await?;

    app.get(format!("/boxes/{machine}/status"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_json_path("usage.points.0.memory_bytes", GIB);
    app.assert_database_count("box_usage_samples", 2).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_failed_sample_keeps_the_last_samples_and_the_status_marks_them_stale(
    app: Application,
) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let machine = boxed("bob", 7).await?;
    let _processes = sc_stats(vec![stats(json!([running(&machine, 0, GIB)])), sc_fails(), sc_fails()]);
    box_usage::sample().await?;

    app.travel(4.minutes());
    assert!(box_usage::sample().await.is_err());
    app.travel(50.minutes());
    assert!(box_usage::sample().await.is_err());

    app.assert_database_count("box_usage_samples", 1).await;
    app.get(format!("/boxes/{machine}/status"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_json_path("usage.stale", true)
        .assert_json_path("usage.points.0.memory_bytes", GIB);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_status_of_a_running_box_carries_its_cpu_and_memory_and_runs_no_sc(
    app: Application,
) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    let sampled = boxed("bob", 7).await?;
    let never = boxed("bob", 8).await?;
    let sampling = sc_stats(vec![
        stats(json!([running(&sampled, 0, GIB)])),
        stats(json!([running(&sampled, 60_000_000_000, 2 * GIB)])),
    ]);
    app.freeze_second();
    box_usage::sample().await?;
    app.travel(1.minute());
    box_usage::sample().await?;
    drop(sampling);

    let processes = process::fake().prevent_stray_processes();
    app.get(format!("/boxes/{sampled}/status"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_json(json!({
            "issue_state": "open",
            "stale": false,
            "usage": {
                "points": [
                    { "cpu_percent": null, "memory_bytes": GIB },
                    { "cpu_percent": 50.0, "memory_bytes": 2 * GIB },
                ],
                "memory_limit_bytes": 4 * GIB,
                "stale": false,
            },
        }));
    app.get(format!("/boxes/{never}/status"))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_json(json!({ "issue_state": "open", "usage": null }));

    processes.assert_nothing_ran();

    Ok(())
}
