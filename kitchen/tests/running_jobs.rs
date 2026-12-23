//! Every page counts the unfinished jobs the person can see (`running_jobs`, #413): the number
//! `/jobs` lists as running.

mod support;

use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const KITCHEN_REPO: &str = "moyn-dev/kitchen";

fn lena() -> Person {
    Person::new("lena").writes(KITCHEN_REPO).issues("moyn-dev/kitchen#7")
}

fn running_jobs(page: &TestResponse) -> Value {
    page.assert_inertia()
        .prop("running_jobs")
        .cloned()
        .expect("running_jobs")
}

#[laravel::test(app = simulated_app)]
async fn the_running_count_is_what_jobs_lists_as_running(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let launcher = sign_in(&app, &lena()).await;
    let writer = sign_in(&app, &Person::new("ada").writes(KITCHEN_REPO)).await;
    let reader = sign_in(&app, &Person::new("bob").reads(KITCHEN_REPO)).await;
    let outsider = sign_in(&app, &Person::new("dave").reads("moyn-dev/secret")).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .form([("return", "/boxes")])
        .with_cookies_from(&launcher)
        .await
        .assert_redirect_to("/boxes");

    for (browser, seen) in [(&writer, 1), (&reader, 1), (&outsider, 0)] {
        let jobs = app.get("/jobs").with_cookies_from(browser).await;
        let listed = jobs
            .assert_inertia()
            .prop("running")
            .and_then(Value::as_array)
            .map(Vec::len)
            .expect("the running jobs");
        assert_eq!(listed, seen);
        // Others' jobs are a number counted behind the page (#567): not known on the first page.
        let mut counted = running_jobs(&jobs);
        for _ in 0..1000 {
            if counted != Value::Null {
                break;
            }
            laravel::task::sleep(10.milliseconds()).await;
            counted = running_jobs(&app.get("/jobs").with_cookies_from(browser).await);
        }
        assert_eq!(counted, json!(seen));
        assert_eq!(
            running_jobs(&app.get("/").with_cookies_from(browser).await),
            json!(seen)
        );
    }

    // The launch took the launcher's token: her own job is counted without one, and the list's
    // poll asks for the count again.
    let list = app.get("/?view=mine").with_cookies_from(&launcher).await;
    assert_eq!(running_jobs(&list), json!(1));
    list.assert_inertia()
        .reload_only(&["boxes", "running_jobs"])
        .await
        .equals("running_jobs", 1)
        .equals("boxes.0.job.state", "queued")
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_a_token_the_count_is_the_persons_own_and_the_page_renders(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let _queue = queue::fake();
    let ada = sign_in(
        &app,
        &Person::new("ada").writes(KITCHEN_REPO).issues("moyn-dev/kitchen#9"),
    )
    .await;
    app.post("/moyn-dev/kitchen/issues/9")
        .form([("return", "/")])
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to("/");
    let launcher = sign_in(&app, &lena()).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .form([("return", "/")])
        .with_cookies_from(&launcher)
        .await
        .assert_redirect_to("/");

    // Lena can read Ada's launch, but her token went to her Box: the count is her own.
    let home = app.get("/").with_cookies_from(&launcher).await;
    home.assert_ok();
    assert_eq!(running_jobs(&home), json!(1));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_guest_has_no_count(app: Application) -> laravel::Result<()> {
    let home = app.get("/").await;

    assert_eq!(running_jobs(&home), Value::Null);

    Ok(())
}
