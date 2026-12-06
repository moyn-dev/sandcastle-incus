//! `sc box stop` and `sc box delete`: `POST /api/cli/boxes/{box}/stop` and
//! `DELETE /api/cli/boxes/{box}`. The launcher alone starts either job, as on the page.

mod support;

use app::jobs::{DeleteBox, StopBox};
use app::models::{Job, JobKind, JobState};
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

const KITCHEN_REPO: &str = "moyn-dev/kitchen";

async fn stop(app: &Application, token: &str, machine: &str) -> TestResponse {
    call(app, token, "POST", &format!("/api/cli/boxes/{machine}/stop"), None).await
}

async fn remove(app: &Application, token: &str, machine: &str) -> TestResponse {
    delete(app, token, &format!("/api/cli/boxes/{machine}")).await
}

async fn unfinished(kind: JobKind) -> laravel::Result<Vec<Job>> {
    Job::query()
        .filter(Job::kind.eq(kind))
        .filter(Job::state.eq(JobState::Queued))
        .get()
        .await
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_stops_their_box_without_a_github_grant(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let jobs = queue::fake().only::<StopBox>();
    let lena = cli_token(&app, &Person::new("lena").writes(KITCHEN_REPO)).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    drop_grant(&lena).await?;

    let answer = stop(&app, &lena, &record.machine).await.assert_status(202).json();

    let queued = unfinished(JobKind::Stop).await?;
    assert_eq!(queued.len(), 1, "one stop job");
    assert_eq!(
        answer,
        json!({ "job": queued[0].id, "kind": "stop", "machine": "lena-kitchen-7" })
    );
    jobs.assert_pushed_times::<StopBox>(1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_deletes_their_box_without_a_github_grant(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let jobs = queue::fake().only::<DeleteBox>();
    let lena = cli_token(&app, &Person::new("lena").writes(KITCHEN_REPO)).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    drop_grant(&lena).await?;

    let answer = remove(&app, &lena, &record.machine).await.assert_status(202).json();

    let queued = unfinished(JobKind::Delete).await?;
    assert_eq!(queued.len(), 1, "one delete job");
    assert_eq!(
        answer,
        json!({ "job": queued[0].id, "kind": "delete", "machine": "lena-kitchen-7" })
    );
    jobs.assert_pushed_times::<DeleteBox>(1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_with_an_unfinished_job_names_that_job(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let jobs = queue::fake();
    let lena = cli_token(&app, &Person::new("lena").writes(KITCHEN_REPO)).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;

    let stopping = stop(&app, &lena, &record.machine).await.assert_status(202).json();

    for refused in [
        stop(&app, &lena, &record.machine).await,
        remove(&app, &lena, &record.machine).await,
    ] {
        refused.assert_status(409).assert_exact_json(json!({
            "error": "lena-kitchen-7 has an unfinished job already.",
            "job": stopping["job"],
            "kind": "stop",
        }));
    }
    jobs.assert_pushed_times::<StopBox>(1);
    jobs.assert_pushed_times::<DeleteBox>(0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn only_the_launcher_stops_or_deletes(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let jobs = queue::fake();
    sign_in(&app, &Person::new("lena").writes(KITCHEN_REPO)).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let wanda = cli_token(&app, &Person::new("wanda").writes(KITCHEN_REPO)).await;
    let rita = cli_token(&app, &Person::new("rita").reads(KITCHEN_REPO)).await;
    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;

    for (token, status) in [(&wanda, 403), (&rita, 403), (&sam, 404)] {
        stop(&app, token, &record.machine).await.assert_status(status);
        remove(&app, token, &record.machine).await.assert_status(status);
    }
    stop(&app, &wanda, &record.machine)
        .await
        .assert_exact_json(json!({ "error": "You see this, and you may not do that to it." }));
    remove(&app, &wanda, "nobody-kitchen-1")
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "error": "There is no such thing, or you may not see it." }));

    jobs.assert_nothing_pushed();
    app.assert_database_count("box_jobs", 1).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn someone_else_without_a_grant_is_asked_for_one(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let jobs = queue::fake();
    sign_in(&app, &Person::new("lena").writes(KITCHEN_REPO)).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let wanda = cli_token(&app, &Person::new("wanda").writes(KITCHEN_REPO)).await;
    drop_grant(&wanda).await?;

    for refused in [
        stop(&app, &wanda, &record.machine).await,
        remove(&app, &wanda, &record.machine).await,
    ] {
        refused
            .assert_status(428)
            .assert_exact_json(json!({ "error": "github_token_needed" }));
    }
    jobs.assert_nothing_pushed();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_a_cli_token_nothing_starts(app: Application) -> laravel::Result<()> {
    let jobs = queue::fake();
    sign_in(&app, &Person::new("lena").writes(KITCHEN_REPO)).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;

    stop(&app, "not-a-token", &record.machine).await.assert_status(401);
    remove(&app, "not-a-token", &record.machine).await.assert_status(401);
    jobs.assert_nothing_pushed();

    Ok(())
}
