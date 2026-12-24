//! A launch, stop or delete started from the Box list or the home page stays there (#413): the
//! list's forms send `return` and the row shows the job.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use app::models::{BoxRecord, Job, JobKind, JobState};
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const KITCHEN_REPO: &str = "moyn-dev/kitchen";
const BOX: &str = "lena-kitchen-7";

fn lena() -> Person {
    Person::new("lena").writes(KITCHEN_REPO).issues("moyn-dev/kitchen#7")
}

/// What the Box list or the home page says of a row's newest job.
fn job_of(page: &TestResponse, machine: &str) -> Value {
    let boxes = page.assert_inertia().prop("boxes").cloned().expect("a list of Boxes");
    boxes
        .as_array()
        .expect("a list of Boxes")
        .iter()
        .find(|row| row["machine"] == machine)
        .map(|row| row["job"].clone())
        .unwrap_or_else(|| panic!("no row for {machine} in {boxes}"))
}

async fn newest_job() -> laravel::Result<Job> {
    Ok(Job::query().order_by(Job::id.desc()).first().await?.expect("a job"))
}

#[laravel::test(app = simulated_app)]
async fn a_launch_from_a_list_goes_back_to_it_and_its_row_shows_the_launch(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();

    for (page, component) in [("/?view=mine", "Dashboard"), ("/", "Dashboard")] {
        let browser = sign_in(&app, &lena()).await;
        app.post("/moyn-dev/kitchen/issues/7")
            .form([("return", page)])
            .with_cookies_from(&browser)
            .await
            .assert_status(303)
            .assert_redirect_to(page);
        let mut job = newest_job().await?;
        assert_eq!((job.kind, job.state), (JobKind::Launch, JobState::Queued));

        let shown = app.get(page).with_cookies_from(&browser).await;
        shown.assert_inertia().component(component);
        assert_eq!(
            job_of(&shown, BOX),
            json!({ "id": job.id, "kind": "launch", "state": "queued" })
        );

        // What the list's poll asks for.
        let polled = shown.assert_inertia().reload_only(&["boxes"]).await;
        polled.equals("boxes.0.job.kind", "launch").etc();

        // Done, so the next launch is not busy.
        laravel::model::update!(job { state: JobState::Done }).await?;
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_relaunch_from_the_tools_page_goes_back_to_it(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();

    for page in ["/tools", "/tools?boxes=others"] {
        let browser = sign_in(&app, &lena()).await;
        app.post("/moyn-dev/kitchen/issues/7")
            .form([("return", page)])
            .with_cookies_from(&browser)
            .await
            .assert_status(303)
            .assert_redirect_to(page);
        let mut job = newest_job().await?;
        // The Tools page's card follows the job it started, as a Dashboard card does (#584).
        app.get(page)
            .with_cookies_from(&browser)
            .await
            .assert_inertia()
            .component("Tools/Index")
            .equals("started_job", json!({ "job": job.id, "machine": BOX }))
            .etc();
        laravel::model::update!(job { state: JobState::Done }).await?;
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launch_without_return_still_goes_to_its_job(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let browser = sign_in(&app, &lena()).await;

    let launched = app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&browser).await;

    launched.assert_redirect_to(format!("/jobs/{}", newest_job().await?.id));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_return_that_is_not_a_list_is_refused_and_not_followed(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let browser = sign_in(&app, &lena()).await;

    for elsewhere in ["https://evil.example", "/stats", "/?view=evil", "//evil.example/boxes"] {
        app.post("/moyn-dev/kitchen/issues/7")
            .form([("return", elsewhere)])
            .from("/boxes")
            .with_cookies_from(&browser)
            .await
            .assert_redirect_back_with_errors(&["return"]);
    }
    assert_eq!(Job::query().count().await?, 0, "no job was started");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_busy_box_and_a_refused_launch_come_back_to_the_list_with_a_sentence(
    app: Application,
) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let first = sign_in(&app, &lena()).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .form([("return", "/boxes")])
        .with_cookies_from(&first)
        .await
        .assert_redirect_to("/boxes");

    let again = sign_in(&app, &lena()).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .form([("return", "/boxes")])
        .with_cookies_from(&again)
        .await
        .assert_redirect_to("/boxes")
        .assert_session_has("status", "lena-kitchen-7 has an unfinished launch already.");

    // moyn-dev/kitchen has no issue 8: the refusal is the home page's flash.
    let refused = app
        .post("/moyn-dev/kitchen/issues/8")
        .form([("return", "/")])
        .with_cookies_from(&again)
        .await;
    refused.assert_redirect_to("/");
    let home = app.get("/").with_cookies_from(&refused).await;
    let status = home.assert_inertia().prop("status").cloned();
    assert!(
        status
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|sentence| !sentence.is_empty()),
        "a refusal sentence, got {status:?}"
    );
    assert_eq!(Job::query().count().await?, 1, "the refusal started nothing");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stop_and_a_delete_from_a_list_go_back_to_it(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    machines.lock().unwrap().push(BOX.to_owned());
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let browser = sign_in(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;

    app.post(format!("/boxes/{BOX}/stop"))
        .form([("return", "/")])
        .with_cookies_from(&browser)
        .await
        .assert_status(303)
        .assert_redirect_to("/");
    let mut stop = newest_job().await?;
    let home = app.get("/").with_cookies_from(&browser).await;
    assert_eq!(
        job_of(&home, BOX),
        json!({ "id": stop.id, "kind": "stop", "state": "queued" })
    );
    laravel::model::update!(stop { state: JobState::Done }).await?;

    // Inertia sends a DELETE's data as a JSON body.
    app.delete(format!("/boxes/{BOX}"))
        .json(json!({ "return": "/boxes" }))
        .with_cookies_from(&browser)
        .await
        .assert_status(303)
        .assert_redirect_to("/boxes");
    let delete = newest_job().await?;
    let list = app.get("/?view=mine").with_cookies_from(&browser).await;
    assert_eq!(
        job_of(&list, BOX),
        json!({ "id": delete.id, "kind": "delete", "state": "queued" })
    );

    // Without `return`, both still go to the job.
    app.post(format!("/boxes/{BOX}/stop"))
        .with_cookies_from(&browser)
        .await
        .assert_redirect_to(format!("/jobs/{}", delete.id))
        .assert_session_has("status", "lena-kitchen-7 has an unfinished job already. This is it.");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stop_or_delete_of_someone_elses_box_from_a_list_is_its_flash(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    machines.lock().unwrap().push(BOX.to_owned());
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    sign_in(&app, &lena()).await;
    let ada = sign_in(&app, &Person::new("ada").writes(KITCHEN_REPO)).await;
    let dave = sign_in(&app, &Person::new("dave").reads("moyn-dev/secret")).await;
    launched_box("lena", "kitchen", 7).await?;

    app.delete(format!("/boxes/{BOX}"))
        .json(json!({ "return": "/boxes" }))
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to("/boxes")
        .assert_session_has("status", "Only the launcher of lena-kitchen-7 may stop or delete it.");
    app.post(format!("/boxes/{BOX}/stop"))
        .form([("return", "/")])
        .with_cookies_from(&dave)
        .await
        .assert_redirect_to("/")
        .assert_session_has("status", "There is no Box lena-kitchen-7.");
    // Without `return` they stay the error pages they were.
    app.delete(format!("/boxes/{BOX}"))
        .with_cookies_from(&ada)
        .await
        .assert_forbidden();
    assert_eq!(Job::query().count().await?, 1, "only the launch");

    Ok(())
}

/// The launch field on a list (#421): a pasted link is launched at once and the person stays on
/// the list.
async fn paste(app: &Application, browser: &TestResponse, url: &str, page: &str) -> TestResponse {
    app.post("/launches")
        .form([("url", url), ("return", page)])
        .with_cookies_from(browser)
        .await
}

#[laravel::test(app = simulated_app)]
async fn a_link_pasted_on_a_list_launches_and_stays_on_the_list(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();

    for (page, component) in [("/?view=mine", "Dashboard"), ("/", "Dashboard")] {
        let browser = sign_in(&app, &lena()).await;
        paste(&app, &browser, "https://github.com/moyn-dev/kitchen/issues/7", page)
            .await
            .assert_status(303)
            .assert_redirect_to(page);
        let mut job = newest_job().await?;
        assert_eq!((job.kind, job.state), (JobKind::Launch, JobState::Queued));
        let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
            .await?
            .expect("the Box");
        assert_eq!(job.box_id, Some(record.id), "the launch keeps its Box's ID");

        let shown = app.get(page).with_cookies_from(&browser).await;
        shown.assert_inertia().component(component);
        assert_eq!(
            job_of(&shown, BOX),
            json!({ "id": job.id, "kind": "launch", "state": "queued" })
        );
        let inertia = shown.assert_inertia();
        assert_eq!(inertia.prop("boxes.0.id"), Some(&json!(format!("B-{}", record.id))));
        assert_eq!(inertia.prop("running_jobs"), Some(&json!(1)));

        laravel::model::update!(job { state: JobState::Done }).await?;
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_refused_paste_on_a_list_is_its_flash(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let browser = sign_in(&app, &lena()).await;

    for (url, sentence) in [
        (
            "elsewhere/kitchen#7",
            "elsewhere/kitchen#7 was not found, or you cannot read it.",
        ),
        (
            "moyn-dev/secret#1",
            "moyn-dev/secret#1 was not found, or you cannot read it.",
        ),
    ] {
        paste(&app, &browser, url, "/boxes")
            .await
            .assert_redirect_to("/boxes")
            .assert_session_has("status", sentence);
    }
    for url in ["not a link", "moyn-dev/kitchen#8", ""] {
        let refused = paste(&app, &browser, url, "/").await;
        refused.assert_redirect_to("/");
        let home = app.get("/").with_cookies_from(&refused).await;
        let status = home.assert_inertia().prop("status").cloned();
        assert!(
            status.as_ref().and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
            "{url:?}: a refusal sentence, got {status:?}"
        );
    }
    assert_eq!(Job::query().count().await?, 0, "no refusal started a job");

    let launched = paste(&app, &browser, "moyn-dev/kitchen#7", "/boxes").await;
    launched.assert_redirect_to("/boxes");
    // The launch handed the session's GitHub token to the Box.
    paste(&app, &launched, "moyn-dev/kitchen#7", "/boxes")
        .await
        .assert_redirect_to("/boxes")
        .assert_session_has("status", "Sign in again, then launch the Box.");
    let again = sign_in(&app, &lena()).await;
    paste(&app, &again, "moyn-dev/kitchen#7", "/")
        .await
        .assert_redirect_to("/")
        .assert_session_has("status", "lena-kitchen-7 has an unfinished launch already.");
    assert_eq!(Job::query().count().await?, 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_relaunch_keeps_the_box_id_and_a_launch_after_a_delete_gets_a_new_one(
    app: Application,
) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let mut ids = Vec::new();

    for deleted_before in [false, false, true] {
        if deleted_before {
            // What a delete job does last.
            BoxRecord::query().filter(BoxRecord::machine.eq(BOX)).delete().await?;
        }
        let browser = sign_in(&app, &lena()).await;
        paste(&app, &browser, "moyn-dev/kitchen#7", "/boxes")
            .await
            .assert_redirect_to("/boxes");
        let mut job = newest_job().await?;
        let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
            .await?
            .expect("the Box");
        assert_eq!(job.box_id, Some(record.id));
        ids.push(record.id);
        laravel::model::update!(job { state: JobState::Done }).await?;
    }

    assert_eq!(ids[0], ids[1], "a relaunch keeps the ID");
    assert!(ids[2] > ids[1], "a launch after a delete gets a new ID: {ids:?}");

    Ok(())
}

/// The header's launch field (#428) sends the page it is on as `return`: the person stays there,
/// and the Dashboard shows the new row with its job.
#[laravel::test(app = simulated_app)]
async fn a_launch_from_the_header_returns_to_the_page_it_came_from(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();

    for page in ["/", "/?view=mine", "/jobs", "/settings"] {
        let browser = sign_in(&app, &lena()).await;
        paste(&app, &browser, "moyn-dev/kitchen#7", page)
            .await
            .assert_status(303)
            .assert_redirect_to(page);
        let mut job = newest_job().await?;
        assert_eq!((job.kind, job.state), (JobKind::Launch, JobState::Queued));

        let back = app.get(page).with_cookies_from(&browser).await;
        back.assert_ok();
        assert_eq!(back.assert_inertia().prop("running_jobs"), Some(&json!(1)), "{page}");
        let dashboard = app.get("/").with_cookies_from(&browser).await;
        assert_eq!(
            job_of(&dashboard, BOX),
            json!({ "id": job.id, "kind": "launch", "state": "queued" })
        );

        laravel::model::update!(job { state: JobState::Done }).await?;
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_refused_launch_from_the_header_is_the_flash_of_its_page(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let browser = sign_in(&app, &lena()).await;

    for page in ["/jobs", "/settings", "/?view=others"] {
        let refused = paste(&app, &browser, "elsewhere/kitchen#7", page).await;
        refused
            .assert_redirect_to(page)
            .assert_session_has("status", "elsewhere/kitchen#7 was not found, or you cannot read it.");
        app.get(page)
            .with_cookies_from(&refused)
            .await
            .assert_inertia()
            .equals("status", "elsewhere/kitchen#7 was not found, or you cannot read it.")
            .etc();
    }
    assert_eq!(Job::query().count().await?, 0, "no refusal started a job");

    Ok(())
}

/// A stop that is done lists the Machines as it ends (#567), so the Dashboard, which waits for no
/// Sandcastle, shows the Box stopped at once. The stop itself listed it running before it stopped.
#[laravel::test(app = simulated_app)]
async fn a_box_a_stop_stopped_is_stopped_on_the_dashboard_at_once(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let launched = launch_project(&machines).prevent_stray_processes();
    let browser = sign_in(&app, &lena()).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&browser).await;
    drop(launched);
    let running = Arc::new(AtomicBool::new(true));
    let listed = running.clone();
    let stopping = laravel::process::fake()
        .with("sc ls --json *", move |_: &laravel::process::Invocation| {
            let state = if listed.load(Ordering::SeqCst) {
                "running"
            } else {
                "stopped"
            };
            let entries = json!([{ "name": BOX, "kind": "machine", "state": state }]);
            laravel::process::result()
                .output(json!({ "listings": [{ "path": PROJECT, "entries": entries }] }).to_string())
        })
        .with("sc stop *", move |_: &laravel::process::Invocation| {
            running.store(false, Ordering::SeqCst);
            laravel::process::result()
        })
        .with("sc connect -q *", "Work: clean\n");
    app.post(format!("/boxes/{BOX}/stop")).with_cookies_from(&browser).await;
    assert_eq!(
        (newest_job().await?.kind, newest_job().await?.state),
        (JobKind::Stop, JobState::Done)
    );
    drop(stopping);
    let processes = laravel::process::fake().prevent_stray_processes();

    app.get("/?view=mine")
        .with_cookies_from(&browser)
        .await
        .assert_inertia()
        .equals("boxes.0.machine", BOX)
        .equals("boxes.0.state", "stopped")
        .etc();
    processes.assert_nothing_ran();

    Ok(())
}
