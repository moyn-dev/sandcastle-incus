//! `GET /api/cli/boxes` and `GET /api/cli/boxes/{box}`: `sc box list`, `sc box show` and
//! `sc box log` (#302).

mod support;

use app::actions::pairing::{self, PairingLinks};
use app::models::{BoxRecord, Work};
use laravel::model::update;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const KITCHEN_REPO: &str = "moyn-dev/kitchen";

fn lena() -> Person {
    Person::new("lena").writes(KITCHEN_REPO).issues("moyn-dev/kitchen#7")
}

fn machines(answer: &Value) -> Vec<&str> {
    answer["boxes"]
        .as_array()
        .expect("a list of Boxes")
        .iter()
        .map(|row| row["machine"].as_str().unwrap_or_default())
        .collect()
}

#[laravel::test(app = simulated_app)]
async fn the_list_is_the_rows_the_page_shows(app: Application) -> laravel::Result<()> {
    let machines_running: Machines = Default::default();
    let _processes = launch_project(&machines_running).prevent_stray_processes();
    let token = cli_token(&app, &lena()).await;
    let browser = sign_in(&app, &lena()).await;
    let (record, job) = launched_box("lena", "kitchen", 7).await?;
    launched_box("lena", "kitchen", 8).await?;
    machines_running.lock().unwrap().push(record.machine.clone());

    let answer = get(&app, &token, "/api/cli/boxes").await.assert_ok().json();
    let page = app.get("/?view=mine").with_cookies_from(&browser).await;

    // `sc` asks GitHub for the issue's state and title; the page loads them later (#419). A page's
    // card is the row with its status, T3 part and version (#567).
    let without_live = |rows: &Value| {
        let mut rows = rows.clone();
        for row in rows.as_array_mut().expect("rows") {
            let row = row.as_object_mut().expect("a row");
            for key in ["issue_state", "title", "status", "t3", "v"] {
                row.remove(key);
            }
        }
        rows
    };
    let page_rows = page.assert_inertia().prop("boxes").expect("rows").clone();
    assert_eq!(without_live(&answer["boxes"]), without_live(&page_rows));
    let page_row = page_rows
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["machine"] == "lena-kitchen-7"))
        .expect("the running Box");
    assert_eq!(page_row["title"], "Recorded title 7");
    assert_eq!(answer["view"], "mine");
    assert_eq!(answer["archives"], json!([]));
    assert_eq!(answer["sandcastle_error"], Value::Null);
    assert_eq!(answer["github_error"], Value::Null);
    let row = answer["boxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["machine"] == "lena-kitchen-7")
        .expect("the running Box");
    assert_eq!(row["path"], format!("{PROJECT}/lena-kitchen-7"));
    assert_eq!(row["state"], "running");
    assert_eq!(row["launcher"], "lena");
    assert_eq!(row["mine"], true);
    assert_eq!(row["reach"], true);
    assert_eq!(row["title"], "Simulated issue 7");
    assert_eq!(row["issue_state"], "open");
    assert_eq!(row["job"], json!({ "id": job.id, "kind": "launch", "state": "done" }));
    assert_eq!(row["herdr_link"], Value::Null);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn own_boxes_and_own_archives_need_no_github(app: Application) -> laravel::Result<()> {
    let machines_running: Machines = Default::default();
    let _processes = launch_project(&machines_running).prevent_stray_processes();
    let token = cli_token(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;
    deleted_archive("lena", "kitchen", 3).await?;
    drop_grant(&token).await?;

    let mine = get(&app, &token, "/api/cli/boxes?view=mine").await.assert_ok().json();
    assert_eq!(machines(&mine), ["lena-kitchen-7"]);
    assert_eq!(mine["boxes"][0]["state"], "absent");
    assert_eq!(mine["boxes"][0]["title"], "Recorded title 7");

    let deleted = get(&app, &token, "/api/cli/boxes?view=deleted")
        .await
        .assert_ok()
        .json();
    assert_eq!(deleted["view"], "deleted");
    assert_eq!(deleted["boxes"], json!([]));
    assert_eq!(deleted["archives"][0]["machine"], "lena-kitchen-3");
    assert_eq!(deleted["archives"][0]["download"], true);

    get(&app, &token, "/api/cli/boxes/lena-kitchen-7").await.assert_ok();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn others_boxes_are_the_ones_github_lets_the_person_read(app: Application) -> laravel::Result<()> {
    let machines_running: Machines = Default::default();
    let _processes = launch_project(&machines_running).prevent_stray_processes();
    sign_in(&app, &lena()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    launched_box("lena", "secret", 1).await?;
    machines_running.lock().unwrap().push(record.machine.clone());
    let rita = cli_token(&app, &Person::new("rita").reads(KITCHEN_REPO)).await;
    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;

    let others = get(&app, &rita, "/api/cli/boxes?view=others").await.assert_ok().json();
    assert_eq!(others["view"], "others");
    assert_eq!(machines(&others), ["lena-kitchen-7"]);
    assert_eq!(others["boxes"][0]["launcher"], "lena");
    assert_eq!(others["boxes"][0]["mine"], false);
    assert_eq!(others["boxes"][0]["reach"], false);

    let others = get(&app, &sam, "/api/cli/boxes?view=others").await.assert_ok().json();
    assert_eq!(others["boxes"], json!([]));
    let mine = get(&app, &rita, "/api/cli/boxes").await.assert_ok().json();
    assert_eq!(mine["boxes"], json!([]));

    drop_grant(&rita).await?;
    get(&app, &rita, "/api/cli/boxes?view=others")
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));
    get(&app, &rita, "/api/cli/boxes").await.assert_ok();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn deleted_boxes_of_others_need_github(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    deleted_archive("lena", "kitchen", 3).await?;
    let rita = cli_token(&app, &Person::new("rita").reads(KITCHEN_REPO)).await;
    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;

    let deleted = get(&app, &rita, "/api/cli/boxes?view=deleted").await.assert_ok().json();
    assert_eq!(deleted["archives"][0]["machine"], "lena-kitchen-3");
    assert_eq!(deleted["archives"][0]["login"], "lena");
    assert_eq!(deleted["archives"][0]["download"], false);
    let deleted = get(&app, &sam, "/api/cli/boxes?view=deleted").await.assert_ok().json();
    assert_eq!(deleted["archives"], json!([]));

    drop_grant(&rita).await?;
    get(&app, &rita, "/api/cli/boxes?view=deleted")
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_shows_its_launch_job_to_whoever_sees_it(app: Application) -> laravel::Result<()> {
    let machines_running: Machines = Default::default();
    let _processes = launch_project(&machines_running).prevent_stray_processes();
    let lena_token = cli_token(&app, &lena()).await;
    let (record, job) = launched_box("lena", "kitchen", 7).await?;
    machines_running.lock().unwrap().push(record.machine.clone());
    let rita = cli_token(&app, &Person::new("rita").reads(KITCHEN_REPO)).await;
    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;

    let shown = get(&app, &lena_token, "/api/cli/boxes/lena-kitchen-7")
        .await
        .assert_ok()
        .json();
    assert_eq!(shown["machine"], "lena-kitchen-7");
    assert_eq!(shown["state"], "running");
    assert_eq!(shown["mine"], true);
    assert_eq!(shown["launch_job"], job.id);
    assert_eq!(shown["pairing"], Value::Null);

    let shown = get(&app, &rita, "/api/cli/boxes/lena-kitchen-7")
        .await
        .assert_ok()
        .json();
    assert_eq!(shown["launch_job"], job.id);
    assert_eq!(shown["reach"], false);

    get(&app, &sam, "/api/cli/boxes/lena-kitchen-7")
        .await
        .assert_not_found()
        .assert_exact_json(json!({ "error": "There is no such thing, or you may not see it." }));
    get(&app, &lena_token, "/api/cli/boxes/nobody-nothing-1")
        .await
        .assert_not_found();

    drop_grant(&rita).await?;
    get(&app, &rita, "/api/cli/boxes/lena-kitchen-7")
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));

    Ok(())
}

/// `sc box delete` asks with what the last stop found, so a Box's answer says it.
#[laravel::test(app = simulated_app)]
async fn a_box_says_what_its_last_work_check_found(app: Application) -> laravel::Result<()> {
    let machines_running: Machines = Default::default();
    let _processes = launch_project(&machines_running).prevent_stray_processes();
    let token = cli_token(&app, &lena()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let path = format!("/api/cli/boxes/{}", record.machine);

    let unchecked = get(&app, &token, &path).await.assert_ok().json();
    assert_eq!(unchecked["work"], Value::Null, "{unchecked}");

    for (work, word) in [(Work::NotPushed, "not_pushed"), (Work::Clean, "clean")] {
        update!(BoxRecord::query().filter(BoxRecord::machine.eq(record.machine.as_str())) {
            work: work,
            work_checked_at: laravel::now(),
        })
        .await?;

        let checked = get(&app, &token, &path).await.assert_ok().json();
        assert_eq!(checked["work"], word, "{checked}");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn pairing_links_are_shown_only_to_the_reaching_person_who_asked(app: Application) -> laravel::Result<()> {
    let machines_running: Machines = Default::default();
    let _processes = launch_project(&machines_running)
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes();
    let lena_token = cli_token(&app, &lena()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    machines_running.lock().unwrap().push(record.machine.clone());
    let wanda = cli_token(&app, &Person::new("wanda").writes(KITCHEN_REPO)).await;
    let rita = cli_token(&app, &Person::new("rita").reads(KITCHEN_REPO)).await;
    let links = PairingLinks::find(
        None,
        [
            "Pairing id: pair-123",
            "Pairing URL: http://0.0.0.0:3773/pair#token=w",
            "App link: t3code://pair?token=w",
        ],
        Some("http://10.0.0.5:3773"),
    )
    .expect("links");
    for login in ["wanda", "rita"] {
        pairing::keep_asked(&record.machine, user(login).await?.id, &links).await?;
    }

    let shown = get(&app, &wanda, "/api/cli/boxes/lena-kitchen-7")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        shown["pairing"],
        json!({
            "pairing_url": "http://10.0.0.5:3773/pair#token=w",
            "app_link": "t3code://pair?token=w",
            "minutes_left": 15,
        })
    );
    let shown = get(&app, &lena_token, "/api/cli/boxes/lena-kitchen-7")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        shown["pairing"],
        Value::Null,
        "the launcher did not ask for these links"
    );
    let shown = get(&app, &rita, "/api/cli/boxes/lena-kitchen-7")
        .await
        .assert_ok()
        .json();
    assert_eq!(shown["pairing"], Value::Null, "a reader does not reach the Box");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_request_without_a_cli_token_is_refused(app: Application) -> laravel::Result<()> {
    app.get("/api/cli/boxes")
        .header("accept", "application/json")
        .await
        .assert_status(401);

    Ok(())
}
