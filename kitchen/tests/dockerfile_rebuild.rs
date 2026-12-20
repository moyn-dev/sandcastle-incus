//! `sc kitchen image rebuild <owner/repo>` (#472, MVP-C): a Kitchen admin starts a rebuild of a
//! repository's Dockerfile image; nobody else may.

mod support;

use app::jobs::RebuildDockerfileImage;
use app::models::{Job, JobKind, JobState};
use laravel::queue;
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

fn admin_app() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada").create()
}

const REBUILD: &str = "/api/cli/repositories/moyn-dev/kitchen/image/rebuilds";

#[laravel::test(app = admin_app)]
async fn only_a_kitchen_admin_starts_a_rebuild_and_one_runs_per_repository(app: Application) -> laravel::Result<()> {
    let jobs = queue::fake().only::<RebuildDockerfileImage>();
    let rita = cli_token(&app, &Person::new("rita").writes("moyn-dev/kitchen")).await;
    let ada = cli_token(&app, &Person::new("ada").reads("moyn-dev/kitchen")).await;

    post(&app, &rita, REBUILD, json!({})).await.assert_status(403);
    post(
        &app,
        &ada,
        "/api/cli/repositories/moyn-dev/hidden/image/rebuilds",
        json!({}),
    )
    .await
    .assert_status(404);
    post(
        &app,
        &ada,
        "/api/cli/repositories/elsewhere/kitchen/image/rebuilds",
        json!({}),
    )
    .await
    .assert_status(404);
    jobs.assert_pushed_times::<RebuildDockerfileImage>(0);

    let started = post(&app, &ada, REBUILD, json!({})).await;
    started.assert_status(202);
    let job = Job::query().first().await?.expect("the rebuild's job");
    assert_eq!((job.kind, job.state), (JobKind::Rebuild, JobState::Queued));
    assert_eq!((job.owner.as_str(), job.repo.as_str()), ("moyn-dev", "kitchen"));
    started.assert_exact_json(json!({ "job": job.id, "kind": "rebuild", "repository": "moyn-dev/kitchen" }));
    jobs.assert_pushed_times::<RebuildDockerfileImage>(1);

    post(&app, &ada, REBUILD, json!({}))
        .await
        .assert_status(409)
        .assert_json_path("job", job.id);
    jobs.assert_pushed_times::<RebuildDockerfileImage>(1);

    Ok(())
}
