//! Another Box for a Launch Target a person has a Box for (#547): from the launch page, from
//! `sc box launch --new` (`POST /api/cli/launches` with `new`) and from MCP's `launch_box`.

mod support;

use app::jobs::{DeleteBox, LaunchBox, StopBox};
use app::models::{BoxRecord, Job, JobKind, JobState};
use laravel::process::ProcessFake;
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

fn bob() -> Person {
    Person::new("bob")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#2,moyn-dev/kitchen#7")
        .with("pulls", "moyn-dev/kitchen#8")
}

/// A browser launch of `path` as bob, signed in again: a launch takes the GitHub token out of the
/// session.
async fn launch_on_page(app: &Application, path: &str, form: &[(&str, &str)]) -> TestResponse {
    let browser = sign_in(app, &bob()).await;
    app.post(path).with_cookies_from(&browser).form(form.to_vec()).await
}

async fn machines_of(kind: &str) -> laravel::Result<Vec<(String, String, Option<u32>)>> {
    let records = BoxRecord::query()
        .filter(BoxRecord::kind.eq(kind))
        .order_by(BoxRecord::id.asc())
        .get()
        .await?;

    Ok(records
        .into_iter()
        .map(|record| (record.machine, record.branch, record.instance))
        .collect())
}

fn box_sh(processes: &ProcessFake, part: &str) -> Vec<String> {
    processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .filter(|command| command.contains("box.sh moyn-dev/kitchen") && command.contains(part))
        .collect()
}

#[laravel::test(app = simulated_app)]
async fn three_boxes_of_one_repository_issue_and_pull_request_run_at_once(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let processes = launch_project(&machines).prevent_stray_processes();

    for path in [
        "/moyn-dev/kitchen",
        "/moyn-dev/kitchen/issues/7",
        "/moyn-dev/kitchen/pull/8",
    ] {
        launch_on_page(&app, path, &[]).await.assert_redirect();
        launch_on_page(&app, path, &[("another", "true")])
            .await
            .assert_redirect();
        launch_on_page(&app, path, &[("another", "true")])
            .await
            .assert_redirect();
    }

    let repository = machines_of("repo").await?;
    let names: Vec<&str> = repository.iter().map(|(machine, ..)| machine.as_str()).collect();
    assert_eq!(names, ["bob-kitchen", "bob-kitchen-i2", "bob-kitchen-i3"]);
    let default_branch = &repository[0].1;
    assert!(
        repository.iter().all(|(_, branch, _)| branch == default_branch),
        "{repository:?}"
    );
    assert_eq!(
        machines_of("issues").await?,
        [
            ("bob-kitchen-7".to_owned(), "issues/7".to_owned(), None),
            (
                "bob-kitchen-7-i2".to_owned(),
                "box/bob-kitchen-7-i2".to_owned(),
                Some(2)
            ),
            (
                "bob-kitchen-7-i3".to_owned(),
                "box/bob-kitchen-7-i3".to_owned(),
                Some(3)
            ),
        ]
    );
    let pulls = machines_of("pull").await?;
    let pulls: Vec<(&str, &str)> = pulls.iter().map(|(m, b, _)| (m.as_str(), b.as_str())).collect();
    assert_eq!(
        &pulls[1..],
        [
            ("bob-kitchen-pr8-i2", "box/bob-kitchen-pr8-i2"),
            ("bob-kitchen-pr8-i3", "box/bob-kitchen-pr8-i3")
        ]
    );
    assert_eq!(pulls[0].0, "bob-kitchen-pr8");

    // All nine run at once, each its own Machine.
    let running = machines.lock().unwrap().clone();
    assert_eq!(running.len(), 9, "{running:?}");
    let jobs = Job::query().filter(Job::state.eq(JobState::Done)).count().await?;
    assert_eq!(jobs, 9);

    // Another Box of an issue or a pull request is told its own branch; a repository's is not.
    assert_eq!(box_sh(&processes, " box/bob-kitchen-7-i2 && ").len(), 1);
    assert_eq!(box_sh(&processes, " box/bob-kitchen-pr8-i3 && ").len(), 1);
    assert_eq!(
        box_sh(&processes, " 3773 && ").len(),
        5,
        "the first Boxes and the repository's"
    );

    // A launch without new still brings the first Box up to date.
    launch_on_page(&app, "/moyn-dev/kitchen/issues/7", &[])
        .await
        .assert_redirect();
    app.assert_database_count("boxes", 9).await;
    let newest = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
    assert_eq!(newest.machine, "bob-kitchen-7");

    // Launch again on a list row launches that row's Box, on its own branch.
    launch_on_page(&app, "/moyn-dev/kitchen/issues/7", &[("machine", "bob-kitchen-7-i3")])
        .await
        .assert_redirect();
    app.assert_database_count("boxes", 9).await;
    let newest = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
    assert_eq!(newest.machine, "bob-kitchen-7-i3");
    assert_eq!(box_sh(&processes, " box/bob-kitchen-7-i3 && ").len(), 2);

    // A name that is not one of the person's Boxes for the target launches nothing.
    launch_on_page(&app, "/moyn-dev/kitchen/issues/7", &[("machine", "bob-kitchen-pr8-i2")])
        .await
        .assert_redirect_to("/moyn-dev/kitchen/issues/7")
        .assert_session_has("status", "You have no Box bob-kitchen-pr8-i2 for moyn-dev/kitchen#7.");
    app.assert_database_count("boxes", 9).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_repositorys_second_box_never_takes_issue_2s_name(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();

    launch_on_page(&app, "/moyn-dev/kitchen/issues/2", &[])
        .await
        .assert_redirect();
    launch_on_page(&app, "/moyn-dev/kitchen", &[]).await.assert_redirect();
    launch_on_page(&app, "/moyn-dev/kitchen", &[("another", "true")])
        .await
        .assert_redirect();

    assert_eq!(machines_of("issues").await?[0].0, "bob-kitchen-2");
    let repository: Vec<String> = machines_of("repo").await?.into_iter().map(|(m, ..)| m).collect();
    assert_eq!(repository, ["bob-kitchen", "bob-kitchen-i2"]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_launch_page_lists_every_box_and_its_launch_another_is_safe_to_submit_twice(
    app: Application,
) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    launch_on_page(&app, "/moyn-dev/kitchen/issues/7", &[])
        .await
        .assert_redirect();

    let browser = sign_in(&app, &bob()).await;
    let page = app.get("/moyn-dev/kitchen/issues/7").with_cookies_from(&browser).await;
    let props = page.assert_inertia();
    let key = props
        .prop("request_id")
        .and_then(Value::as_str)
        .expect("a request ID")
        .to_owned();
    assert_eq!(props.prop("boxes").expect("the Boxes")[0]["machine"], "bob-kitchen-7");

    // The queue holds the launch, so the second submit finds it under way.
    let queue = queue::fake();
    let form = [("another", "true"), ("request_id", key.as_str())];
    let first = launch_on_page(&app, "/moyn-dev/kitchen/issues/7", &form).await;
    let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
    assert_eq!(job.machine, "bob-kitchen-7-i2");
    first.assert_redirect_to(format!("/jobs/{}", job.id));
    launch_on_page(&app, "/moyn-dev/kitchen/issues/7", &form)
        .await
        .assert_redirect_to(format!("/jobs/{}", job.id))
        .assert_session_has(
            "status",
            format!(
                "This request made Box bob-kitchen-7-i2 already. It is launching: job {}. Nothing new was started. This is it.",
                job.id
            ),
        );
    queue.assert_pushed_times::<LaunchBox>(1);
    app.assert_database_count("boxes", 2).await;

    let browser = sign_in(&app, &bob()).await;
    let page = app.get("/moyn-dev/kitchen/issues/7").with_cookies_from(&browser).await;
    let props = page.assert_inertia();
    let boxes = props.prop("boxes").expect("the Boxes");
    assert_eq!(boxes[1]["machine"], "bob-kitchen-7-i2");
    assert_eq!(boxes[1]["branch"], "box/bob-kitchen-7-i2");
    assert_eq!(boxes[1]["job"]["state"], "queued");
    assert_ne!(props.prop("request_id").and_then(Value::as_str), Some(key.as_str()));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_cli_answer_says_when_it_is_an_existing_box_or_job(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(&app, &bob()).await;
    let queue = queue::fake();

    let first = launch(&app, &token, "moyn-dev/kitchen").await.assert_status(202).json();
    assert_eq!(first["machine"], "bob-kitchen");
    assert_eq!(
        (first["existing"].clone(), first["started"].clone()),
        (json!(false), json!(true))
    );
    assert_eq!(
        first["note"],
        format!("Launching the new Box bob-kitchen: job {}.", first["job"])
    );

    // The incident of #547: the second launch answered the same machine and job, and said nothing.
    let again = launch(&app, &token, "moyn-dev/kitchen").await.assert_status(202).json();
    assert_eq!(
        (again["machine"].clone(), again["job"].clone()),
        (first["machine"].clone(), first["job"].clone())
    );
    assert_eq!(
        (again["existing"].clone(), again["started"].clone()),
        (json!(true), json!(false))
    );
    assert_eq!(
        again["note"],
        format!(
            "Box bob-kitchen is launching already: job {}. Nothing new was started.",
            first["job"]
        )
    );

    let another = post(
        &app,
        &token,
        "/api/cli/launches",
        json!({"target":"moyn-dev/kitchen","new":true}),
    )
    .await
    .assert_status(202)
    .json();
    assert_eq!(another["machine"], "bob-kitchen-i2");
    assert_ne!(another["job"], first["job"]);
    assert_eq!(
        (another["existing"].clone(), another["started"].clone()),
        (json!(false), json!(true))
    );
    queue.assert_pushed_times::<LaunchBox>(2);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_retry_with_the_same_request_id_gets_the_box_it_made(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(&app, &bob()).await;
    let ask = |target: &str, key: &str| json!({"target": target, "new": true, "request_id": key});

    let made = post(&app, &token, "/api/cli/launches", ask("kitchen#7", "sc-one"))
        .await
        .assert_status(202)
        .json();
    assert_eq!(made["machine"], "bob-kitchen-7-i2");

    // The launch has ended and the Box runs: the retry answers it, ready, and asks GitHub nothing.
    drop_grant(&token).await?;
    let retried = post(&app, &token, "/api/cli/launches", ask("kitchen#7", "sc-one"))
        .await
        .assert_ok()
        .json();
    assert_eq!(retried["machine"], "bob-kitchen-7-i2");
    assert_eq!(retried["state"], "ready");
    assert_eq!(
        (retried["existing"].clone(), retried["started"].clone()),
        (json!(true), json!(false))
    );
    assert_eq!(
        retried["note"],
        "This request made Box bob-kitchen-7-i2 already. It is ready, so nothing was launched."
    );
    app.assert_database_count("boxes", 1).await;

    let token = cli_token(&app, &bob()).await;
    let other = post(&app, &token, "/api/cli/launches", ask("kitchen#7", "sc-two"))
        .await
        .assert_status(202)
        .json();
    assert_eq!(other["machine"], "bob-kitchen-7-i3");

    post(&app, &token, "/api/cli/launches", ask("kitchen#2", "sc-one"))
        .await
        .assert_unprocessable()
        .assert_json_path(
            "error",
            "This request ID made a Box for another target. Use a new request ID for moyn-dev/kitchen#2.",
        );
    post(
        &app,
        &token,
        "/api/cli/launches",
        json!({"target":"kitchen#7","request_id":"sc-one"}),
    )
    .await
    .assert_unprocessable();
    post(&app, &token, "/api/cli/launches", ask("kitchen#7", "no spaces"))
        .await
        .assert_unprocessable();
    app.assert_database_count("boxes", 2).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn two_requests_for_another_box_at_once_make_two_boxes(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(&app, &bob()).await;
    let _queue = queue::fake();
    let ask = json!({"target":"kitchen#7","new":true});

    let (one, two) = tokio::join!(
        post(&app, &token, "/api/cli/launches", ask.clone()),
        post(&app, &token, "/api/cli/launches", ask.clone()),
    );
    let mut made = [one.assert_status(202).json(), two.assert_status(202).json()]
        .map(|answer| answer["machine"].as_str().unwrap_or_default().to_owned());
    made.sort();
    assert_eq!(made, ["bob-kitchen-7-i2", "bob-kitchen-7-i3"]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn stop_and_delete_act_on_the_chosen_box_alone(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(&app, &bob()).await;
    launch(&app, &token, "kitchen#7").await.assert_status(202);
    post(
        &app,
        &token,
        "/api/cli/launches",
        json!({"target":"kitchen#7","new":true}),
    )
    .await
    .assert_status(202);
    post(
        &app,
        &token,
        "/api/cli/launches",
        json!({"target":"kitchen#7","new":true}),
    )
    .await
    .assert_status(202);

    let listed: Vec<String> = get(&app, &token, "/api/cli/boxes").await.assert_ok().json()["boxes"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["machine"].as_str().unwrap_or_default().to_owned())
        .collect();
    for machine in ["bob-kitchen-7", "bob-kitchen-7-i2", "bob-kitchen-7-i3"] {
        assert!(listed.iter().any(|listed| listed == machine), "{machine} in {listed:?}");
    }

    let queue = queue::fake();
    call(&app, &token, "POST", "/api/cli/boxes/bob-kitchen-7-i2/stop", None)
        .await
        .assert_status(202)
        .assert_json_path("machine", "bob-kitchen-7-i2");
    delete(&app, &token, "/api/cli/boxes/bob-kitchen-7-i3")
        .await
        .assert_status(202)
        .assert_json_path("machine", "bob-kitchen-7-i3");
    queue.assert_pushed_times::<StopBox>(1);
    queue.assert_pushed_times::<DeleteBox>(1);
    let unfinished: Vec<(JobKind, String)> = Job::query()
        .filter(Job::state.eq(JobState::Queued))
        .get()
        .await?
        .into_iter()
        .map(|job| (job.kind, job.machine))
        .collect();
    assert_eq!(
        unfinished,
        [
            (JobKind::Stop, "bob-kitchen-7-i2".to_owned()),
            (JobKind::Delete, "bob-kitchen-7-i3".to_owned()),
        ]
    );

    Ok(())
}

/// Bob's first Box for issue 7 works on `issues/7` and his second on `box/bob-kitchen-7-i2`; alice's
/// second is hers. Pull request 19 is from bob's second Box's branch, 20 from alice's.
fn with_pulls(login: &'static str) -> Person {
    Person::new(login)
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with(
            "heads",
            "moyn-dev/kitchen#19=box/bob-kitchen-7-i2,moyn-dev/kitchen#20=box/alice-kitchen-7-i2",
        )
}

async fn pulls_of(app: &Application, person: &Person, machine: &str) -> Value {
    let browser = sign_in(app, person).await;
    app.get(format!("/boxes/{machine}/status"))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json()
}

/// The review of #549: another Box's branch, `issues/7-i2`, read as a follow-up of `issues/7`, so the
/// first Box showed the second's pull request as its own; and two people's second Boxes shared it.
#[laravel::test(app = simulated_app)]
async fn each_box_of_an_issue_shows_the_pull_requests_of_its_own_branch(app: Application) -> laravel::Result<()> {
    let machines: Machines = Default::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    for login in ["bob", "alice"] {
        let token = cli_token(&app, &with_pulls(login)).await;
        launch(&app, &token, "kitchen#7").await.assert_status(202);
        post(
            &app,
            &token,
            "/api/cli/launches",
            json!({"target":"kitchen#7","new":true}),
        )
        .await
        .assert_status(202);
    }
    let branches: Vec<String> = machines_of("issues").await?.into_iter().map(|(_, b, _)| b).collect();
    assert_eq!(
        branches,
        ["issues/7", "box/bob-kitchen-7-i2", "issues/7", "box/alice-kitchen-7-i2"]
    );

    let first = pulls_of(&app, &with_pulls("bob"), "bob-kitchen-7").await;
    assert_eq!(first["pull"], Value::Null, "{first}");
    assert_eq!(first["pulls"], json!([]), "{first}");
    let second = pulls_of(&app, &with_pulls("bob"), "bob-kitchen-7-i2").await;
    assert_eq!(second["pull"]["number"], 19, "{second}");
    let numbers: Vec<&Value> = second["pulls"]
        .as_array()
        .expect("pulls")
        .iter()
        .map(|pull| &pull["number"])
        .collect();
    assert_eq!(numbers, [&json!(19)]);
    let hers = pulls_of(&app, &with_pulls("alice"), "alice-kitchen-7-i2").await;
    assert_eq!(hers["pull"]["number"], 20, "{hers}");

    Ok(())
}
