mod support;

use app::models::{Job, JobKind, JobState};
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

/// A launch of `launcher`'s in `ORG/repo` that is still running.
async fn running_launch(launcher: &str, repo: &str, number: u64) -> laravel::Result<Job> {
    let user = user(launcher).await?;
    create!(Job {
        kind: JobKind::Launch,
        machine: format!("{launcher}-{repo}-{number}"),
        user_id: user.id,
        owner: ORG,
        repo: repo,
        state: JobState::Running,
    })
    .await
}

fn ids(list: &Value, part: &str) -> Vec<u64> {
    list[part]
        .as_array()
        .unwrap_or_else(|| panic!("a list of {part} jobs"))
        .iter()
        .map(|row| row["id"].as_u64().expect("an id"))
        .collect()
}

#[laravel::test(app = simulated_app)]
async fn a_reader_gets_the_rows_of_the_job_list_page(app: Application) -> laravel::Result<()> {
    let lena = Person::new("lena").writes("moyn-dev/kitchen");
    sign_in(&app, &lena).await;
    sign_in(&app, &Person::new("sam").writes("moyn-dev/other")).await;
    let (_, done) = launched_box("lena", "kitchen", 7).await?;
    let running = running_launch("lena", "kitchen", 8).await?;
    let (_, other) = launched_box("sam", "other", 1).await?;

    let rita = Person::new("rita").reads("moyn-dev/kitchen");
    let token = cli_token(&app, &rita).await;
    let browser = sign_in(&app, &rita).await;
    let page = app.get("/jobs").with_cookies_from(&browser).await;

    let answer = get(&app, &token, "/api/cli/jobs").await.assert_ok().json();
    assert_eq!(ids(&answer, "running"), [running.id]);
    assert_eq!(ids(&answer, "past"), [done.id]);
    assert!(!ids(&answer, "past").contains(&other.id));
    assert_eq!(
        answer["past"][0],
        json!({
            "id": done.id,
            "kind": "launch",
            "state": "done",
            "machine": "lena-kitchen-7",
            "repository": "moyn-dev/kitchen",
            "login": "lena",
            "started_at": null,
            "seconds": null,
        })
    );
    assert_eq!(answer["github_error"], Value::Null);

    let props = page.assert_inertia();
    props.component("Jobs/Index").etc();
    for part in ["running", "past", "github_error"] {
        assert_eq!(props.prop(part), Some(&answer[part]), "the page's {part} and the API's");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stranger_sees_no_job_of_a_repository_they_cannot_read(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    launched_box("lena", "kitchen", 7).await?;
    running_launch("lena", "kitchen", 8).await?;
    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;

    get(&app, &sam, "/api/cli/jobs")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "running": [], "past": [], "github_error": null }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn own_jobs_ask_github_nothing_and_another_persons_job_needs_a_grant(app: Application) -> laravel::Result<()> {
    let lena = cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let (_, mine) = launched_box("lena", "kitchen", 7).await?;
    drop_grant(&lena).await?;

    let answer = get(&app, &lena, "/api/cli/jobs").await.assert_ok().json();
    assert_eq!(ids(&answer, "past"), [mine.id]);

    sign_in(&app, &Person::new("wanda").writes("moyn-dev/kitchen")).await;
    launched_box("wanda", "kitchen", 9).await?;
    get(&app, &lena, "/api/cli/jobs")
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_job_list_needs_a_cli_token(app: Application) -> laravel::Result<()> {
    app.get("/api/cli/jobs")
        .header("Accept", "application/json")
        .await
        .assert_status(401);

    Ok(())
}
