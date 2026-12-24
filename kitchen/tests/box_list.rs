mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use app::actions::github::{self, IssueState};
use app::actions::sc::{self, MachineState};
use app::models::{Archive, BoxRecord, Job, JobKind, JobState, TargetState, User};
use laravel::auth::social::Token;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use support::answered;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const PAIRING_TOKEN: &str = "ghu_PairingToken1234567890";

fn kitchen() -> laravel::foundation::ApplicationBuilder {
    app::testing::configure().with_envs([
        ("APP_URL", "https://kitchen.example.dev"),
        ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ("KITCHEN_SC_BIN", "sc"),
        ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
    ])
}

fn simulated_app() -> Application {
    kitchen().create()
}

fn herdr_app() -> Application {
    kitchen().with_env("KITCHEN_HERDR_LINKS", "true").create()
}

/// Bob reads `moyn-dev/kitchen` and Carol can write to it; Dave reads only `moyn-dev/secret`.
async fn sign_in(app: &Application, login: &str) -> TestResponse {
    let access = match login {
        "dave" => ("read", "moyn-dev/secret"),
        "carol" => ("write", "moyn-dev/kitchen"),
        _ => ("read", "moyn-dev/kitchen"),
    };
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            access,
            ("issues", "moyn-dev/kitchen#7,moyn-dev/kitchen#9,moyn-dev/secret#1"),
            ("closed", "moyn-dev/kitchen#9"),
        ])
        .await
}

async fn user(login: &str) -> laravel::Result<User> {
    Ok(User::first_where(User::login.eq(login)).await?.expect("signed in"))
}

/// A Box of `login` for `repo`'s issue `number`, and its finished launch.
async fn launched(login: &str, repo: &str, number: u64) -> laravel::Result<Job> {
    let user = user(login).await?;
    let machine = format!("{login}-{repo}-{number}");
    create!(BoxRecord {
        machine: &machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: repo,
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        title: format!("Recorded title {number}"),
        launched_at: laravel::now(),
    })
    .await?;

    create!(Job {
        kind: JobKind::Launch,
        machine: &machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: repo,
        state: JobState::Done,
    })
    .await
}

/// Everyone's Boxes: Bob's and Carol's in `moyn-dev/kitchen`, Dave's in `moyn-dev/secret`.
async fn everyones_boxes(app: &Application) -> laravel::Result<(TestResponse, TestResponse, TestResponse)> {
    let bob = sign_in(app, "bob").await;
    let carol = sign_in(app, "carol").await;
    let dave = sign_in(app, "dave").await;
    launched("bob", "kitchen", 7).await?;
    launched("carol", "kitchen", 9).await?;
    launched("dave", "secret", 1).await?;

    Ok((bob, carol, dave))
}

fn listing(running: &[&str]) -> String {
    let entries: Vec<Value> = running
        .iter()
        .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
        .collect();

    json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
}

fn sc_listing(running: &'static [&'static str]) -> ProcessFake {
    process::fake()
        .with("sc ls --json *", listing(running))
        .prevent_stray_processes()
}

/// What `sc ls` answers now, kept for the Dashboard as the `t3-attention` tick keeps it.
async fn keep_listing() {
    let _ = app::actions::sc::machines().await;
}

fn machines_of(response: &TestResponse) -> Vec<String> {
    response
        .assert_inertia()
        .prop("boxes")
        .and_then(Value::as_array)
        .expect("a list of Boxes")
        .iter()
        .map(|row| row["machine"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[laravel::test(app = simulated_app)]
async fn a_person_sees_their_boxes_and_others_in_repositories_they_can_read_and_no_more(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc_listing(&["bob-kitchen-7", "carol-kitchen-9", "dave-secret-1"]);
    let (bob, _carol, dave) = everyones_boxes(&app).await?;
    keep_listing().await;

    let mine = app.get("/?view=mine").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&mine), ["bob-kitchen-7"]);
    mine.assert_inertia()
        .component("Dashboard")
        .equals("view", "mine")
        .equals("boxes.0.state", "running")
        .equals("boxes.0.issue_state", Value::Null)
        .equals("boxes.0.title", "Recorded title 7")
        .equals("boxes.0.path", format!("{PROJECT}/bob-kitchen-7"))
        .equals("boxes.0.job.state", "done")
        .equals("boxes.0.herdr_link", Value::Null)
        .etc();

    let others = app.get("/?view=others").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&others), ["carol-kitchen-9"]);
    others
        .assert_inertia()
        .equals("boxes.0.launcher", "carol")
        .equals("boxes.0.mine", false)
        .etc();
    answered(&app, &bob, "/boxes/bob-kitchen-7/status")
        .await
        .assert_ok()
        .assert_json(json!({ "issue_state": "open", "title": "Simulated issue 7", "stale": false }));
    answered(&app, &bob, "/boxes/carol-kitchen-9/status")
        .await
        .assert_json(json!({ "issue_state": "closed", "stale": false }));

    let others = app.get("/?view=others").with_cookies_from(&dave).await;
    assert!(machines_of(&others).is_empty());
    others.assert_dont_see("kitchen-7").assert_dont_see("kitchen-9");

    let deleted = app.get("/?view=deleted").with_cookies_from(&bob).await;
    assert!(machines_of(&deleted).is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_list_says_so_when_sandcastle_does_not_answer(app: Application) -> laravel::Result<()> {
    let _processes = process::fake()
        .with(
            "sc ls --json *",
            process::result().exit_code(1).error_output("no route"),
        )
        .prevent_stray_processes();
    let (bob, _, _) = everyones_boxes(&app).await?;
    keep_listing().await;

    app.get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("boxes.0.state", "unknown")
        .equals(
            "sandcastle_error",
            "Sandcastle did not answer, so the states of the Boxes are unknown.",
        )
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn jobs_and_launch_logs_are_shown_to_readers_of_their_repository_only(app: Application) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let (bob, _carol, dave) = everyones_boxes(&app).await?;
    let carols = Job::first_where(Job::machine.eq("carol-kitchen-9"))
        .await?
        .expect("a job");
    let daves = Job::first_where(Job::machine.eq("dave-secret-1"))
        .await?
        .expect("a job");
    let mut running = launched_again("bob-kitchen-7").await?;

    let jobs = app.get("/jobs").with_cookies_from(&bob).await;
    let page = jobs.assert_inertia();
    page.component("Jobs/Index")
        .has_count("running", 1)
        .equals("running.0.id", running.id)
        .equals("running.0.login", "bob")
        .has_count("past", 2)
        .etc();
    jobs.assert_dont_see("dave-secret-1");

    app.get("/jobs")
        .with_cookies_from(&dave)
        .await
        .assert_inertia()
        .has_count("running", 0)
        .has_count("past", 1)
        .equals("past.0.machine", "dave-secret-1")
        .etc();

    app.get("/boxes/carol-kitchen-9/log")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to(format!("/jobs/{}", carols.id));
    app.get("/boxes/dave-secret-1/log")
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    app.get("/boxes/bob-kitchen-7/log")
        .with_cookies_from(&dave)
        .await
        .assert_not_found();
    app.get(format!("/jobs/{}", daves.id))
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    app.get(format!("/jobs/{}/state", daves.id))
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    app.get(format!("/jobs/{}/state", running.id))
        .with_cookies_from(&dave)
        .await
        .assert_not_found();

    update!(running { state: JobState::Done }).await?;
    app.get("/jobs")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .has_count("running", 0)
        .has_count("past", 3)
        .etc();

    Ok(())
}

/// A second launch of a recorded Box, still running.
async fn launched_again(machine: &str) -> laravel::Result<Job> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .expect("a Box");
    create!(Job {
        kind: JobKind::Launch,
        machine: machine,
        user_id: record.user_id,
        owner: &record.owner,
        repo: &record.repo,
        state: JobState::Running,
        started_at: laravel::now(),
    })
    .await
}

#[laravel::test(app = simulated_app)]
async fn the_toast_follows_a_running_job_and_says_once_how_it_ended(app: Application) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let (bob, carol, _) = everyones_boxes(&app).await?;
    let mut running = launched_again("bob-kitchen-7").await?;

    for page in ["/", "/?view=deleted", "/jobs"] {
        app.get(page)
            .with_cookies_from(&bob)
            .await
            .assert_inertia()
            .equals("job_toast.id", running.id)
            .equals("job_toast.state", "running")
            .equals("job_toast.machine", "bob-kitchen-7")
            .etc();
    }
    app.get("/")
        .with_cookies_from(&carol)
        .await
        .assert_inertia()
        .equals("job_toast", Value::Null)
        .etc();
    app.get(format!("/jobs/{}/state", running.id))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_json(json!({ "id": running.id, "kind": "launch", "state": "running", "machine": "bob-kitchen-7" }));

    update!(running { state: JobState::Done }).await?;
    let ended = app.get("/jobs").with_cookies_from(&bob).await;
    ended
        .assert_inertia()
        .equals("job_toast.id", running.id)
        .equals("job_toast.state", "done")
        .etc();
    app.get("/jobs")
        .with_cookies_from(&ended)
        .await
        .assert_inertia()
        .equals("job_toast", Value::Null)
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_toast_that_saw_the_end_while_polling_is_not_shown_again(app: Application) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let (bob, _, _) = everyones_boxes(&app).await?;
    let mut running = launched_again("bob-kitchen-7").await?;
    let shown = app.get("/").with_cookies_from(&bob).await;

    update!(running {
        state: JobState::Failed
    })
    .await?;
    let polled = app
        .get(format!("/jobs/{}/state", running.id))
        .with_cookies_from(&shown)
        .await;
    polled.assert_json(json!({ "id": running.id, "kind": "launch", "state": "failed", "machine": "bob-kitchen-7" }));

    app.get("/")
        .with_cookies_from(&polled)
        .await
        .assert_inertia()
        .equals("job_toast", Value::Null)
        .etc();

    Ok(())
}

/// How often a Box was asked for a pairing link.
fn pairings_asked(processes: &ProcessFake) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains("box.sh pair"))
        .count()
}

fn pairing_sc(running: &'static [&'static str]) -> ProcessFake {
    process::fake()
        .with("sc ls --json *", listing(running))
        .with(
            "sc connect -q *box.sh pair*",
            format!(
                "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\nApp link: t3code://pair?token={PAIRING_TOKEN}\n"
            ),
        )
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes()
}

#[laravel::test(app = simulated_app)]
async fn a_person_with_write_access_gets_a_new_pairing_link_for_a_running_box_for_them_alone(
    app: Application,
) -> laravel::Result<()> {
    let processes = pairing_sc(&["bob-kitchen-7", "carol-kitchen-9"]);
    let (bob, carol, dave) = everyones_boxes(&app).await?;

    let asked = app.post("/boxes/bob-kitchen-7/pairing").with_cookies_from(&carol).await;
    asked
        .assert_redirect_to("/boxes/bob-kitchen-7/pairing")
        .assert_session_missing("status");
    processes.assert_ran_where(|process| {
        process
            .command()
            .starts_with(&format!("sc connect -q {PROJECT}/bob-kitchen-7 -- "))
            && process.command().contains("box.sh pair")
    });

    app.get("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&asked)
        .await
        .assert_inertia()
        .component("Boxes/Pairing")
        .equals(
            "links.pairing_url",
            format!("http://10.0.0.5:3773/pair#token={PAIRING_TOKEN}"),
        )
        .equals("links.app_link", format!("t3code://pair?token={PAIRING_TOKEN}"))
        .equals("links.minutes_left", 15)
        .etc();
    app.get("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&bob)
        .await
        .assert_dont_see(PAIRING_TOKEN)
        .assert_inertia()
        .equals("links", Value::Null)
        .etc();
    let record = BoxRecord::first_where(BoxRecord::machine.eq("bob-kitchen-7"))
        .await?
        .expect("a Box");
    assert!(record.paired_at.is_some());
    app.assert_database_count("job_lines", 0).await;

    app.post("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&dave)
        .await
        .assert_not_found();
    app.get("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&dave)
        .await
        .assert_not_found();

    // Bob reads the repository of Carol's Box and cannot write to it.
    app.post("/boxes/carol-kitchen-9/pairing")
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    app.get("/boxes/carol-kitchen-9/pairing")
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    assert_eq!(pairings_asked(&processes), 1);

    app.travel(16.minutes());
    let carol = sign_in(&app, "carol").await;
    app.get("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&carol)
        .await
        .assert_dont_see(PAIRING_TOKEN)
        .assert_inertia()
        .equals("links", Value::Null)
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_list_offers_the_terminal_and_pairing_only_to_those_who_reach_the_box(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc_listing(&["bob-kitchen-7", "carol-kitchen-9"]);
    let (bob, carol, _dave) = everyones_boxes(&app).await?;

    let writes = app.get("/?view=others").with_cookies_from(&carol).await;
    assert_eq!(machines_of(&writes), ["bob-kitchen-7"]);
    writes.assert_inertia().equals("boxes.0.reach", true).etc();

    // Bob only reads the repository: he sees Carol's Box, its log and its sessions link, and no
    // way into it.
    let reads = app.get("/?view=others").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&reads), ["carol-kitchen-9"]);
    reads
        .assert_inertia()
        .equals("boxes.0.reach", false)
        .equals("boxes.0.state", "running")
        .etc();
    app.get("/boxes/carol-kitchen-9/log")
        .with_cookies_from(&bob)
        .await
        .assert_redirect();

    let own = app.get("/?view=mine").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&own), ["bob-kitchen-7"]);
    own.assert_inertia().equals("boxes.0.reach", true).etc();
    let home = app.get("/").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&home), ["bob-kitchen-7"]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_is_stopped_or_busy_gives_no_pairing_link(app: Application) -> laravel::Result<()> {
    let stopped = json!({ "listings": [{ "path": PROJECT, "entries": [
        { "name": "bob-kitchen-7", "kind": "machine", "state": "stopped", "privateIP": "10.0.0.5" }
    ] }] })
    .to_string();
    let processes = process::fake()
        .with("sc ls --json *", stopped)
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=x\nApp link: t3code://pair\n",
        )
        .prevent_stray_processes();
    let (bob, _, _) = everyones_boxes(&app).await?;

    app.post("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/boxes/bob-kitchen-7/pairing")
        .assert_session_has("status", "bob-kitchen-7 is not running. Launch it again to start it.");

    launched_again("bob-kitchen-7").await?;
    app.post("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&bob)
        .await
        .assert_session_has(
            "status",
            "bob-kitchen-7 has an unfinished launch. Ask for a pairing link when it has ended.",
        );
    assert!(
        processes
            .ran()
            .iter()
            .all(|process| !process.command().contains("box.sh pair")),
        "no pairing was asked of the Box"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_prints_no_link_shows_none_of_its_output(app: Application) -> laravel::Result<()> {
    let _processes = process::fake()
        .with("sc ls --json *", listing(&["bob-kitchen-7"]))
        .with(
            "sc connect -q *box.sh pair*",
            process::result().exit_code(3).output(format!(
                "half a link #token={PAIRING_TOKEN}\n!! t3 pair failed (exit 3)\n"
            )),
        )
        .prevent_stray_processes();
    let (bob, _, _) = everyones_boxes(&app).await?;

    let refused = app.post("/boxes/bob-kitchen-7/pairing").with_cookies_from(&bob).await;
    refused.assert_session_has(
        "status",
        "bob-kitchen-7 gave no pairing link. Try again; if it fails again, launch the Box again.",
    );
    app.get("/boxes/bob-kitchen-7/pairing")
        .with_cookies_from(&refused)
        .await
        .assert_dont_see(PAIRING_TOKEN)
        .assert_inertia()
        .equals("links", Value::Null)
        .etc();

    Ok(())
}

#[laravel::test(app = herdr_app)]
async fn with_herdr_links_on_a_running_box_has_one_and_the_handler_is_served(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing(&["bob-kitchen-7"]);
    let (bob, _, _) = everyones_boxes(&app).await?;
    keep_listing().await;

    app.get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("herdr", true)
        .equals("boxes.0.herdr_link", "herdr-add://sc/sc/acme/boxes/bob-kitchen-7")
        .etc();
    app.get("/herdr-add")
        .await
        .assert_ok()
        .assert_header("content-disposition", "attachment; filename=\"herdr-add\"")
        .assert_see("herdr-add install");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_herdr_links_there_is_no_link_and_no_handler(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing(&["bob-kitchen-7"]);
    let (bob, _, _) = everyones_boxes(&app).await?;

    app.get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("herdr", false)
        .equals("boxes.0.herdr_link", Value::Null)
        .etc();
    app.get("/herdr-add").await.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn github_says_whether_an_issue_is_open_closed_or_merged(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/7",
            json!({ "title": "Open", "state": "open" }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/8",
            json!({ "title": "Merged", "state": "closed", "pull_request": { "merged_at": "2026-12-01T10:00:00Z" } }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/9",
            json!({ "title": "Closed unmerged", "state": "closed", "pull_request": { "merged_at": null } }),
        )
        .prevent_stray_requests();
    let token = Token {
        access: "ghu_bob".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    };
    let repository = "moyn-dev/kitchen".parse()?;

    for (number, state) in [(7, IssueState::Open), (8, IssueState::Merged), (9, IssueState::Closed)] {
        let issue = github::issue(&token, &repository, number).await?.expect("an issue");
        assert_eq!(issue.state, state, "#{number}");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launcher_sees_their_own_box_without_read_access_and_nobody_else_does(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc_listing(&["bob-secret-1"]);
    let (bob, carol, _) = everyones_boxes(&app).await?;
    let launch = launched("bob", "secret", 1).await?;

    let mine = app.get("/?view=mine").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&mine), ["bob-secret-1", "bob-kitchen-7"]);
    app.get("/boxes/bob-secret-1/log")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to(format!("/jobs/{}", launch.id));

    let others = app.get("/?view=others").with_cookies_from(&carol).await;
    assert_eq!(machines_of(&others), ["bob-kitchen-7"]);
    app.get("/boxes/bob-secret-1/log")
        .with_cookies_from(&carol)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_toast_stops_following_a_job_its_worker_lost(app: Application) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let (_, _, _) = everyones_boxes(&app).await?;
    launched_again("bob-kitchen-7").await?;

    app.travel(106.minutes());
    let bob = sign_in(&app, "bob").await;
    app.get("/")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("job_toast", Value::Null)
        .etc();

    Ok(())
}

/// A Kitchen with a real GitHub client, and a GitHub that signs alice in and then fails every
/// question about a repository.
fn live_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ])
        .create()
}

async fn alice_through_github(app: &Application) -> TestResponse {
    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").expect("a redirect to GitHub").to_owned();
    let state = location
        .split(['?', '&'])
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("a state");

    app.get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await
}

#[laravel::test(app = live_app)]
async fn a_github_that_fails_hides_other_peoples_rows_says_so_and_never_allows(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc_listing(&["alice-kitchen-7"]);
    let _http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .with("api.github.com/repos/*", 502)
        .prevent_stray_requests();
    let alice = alice_through_github(&app).await;
    let bob = User::factory().create().await?;
    let mine = launched("alice", "kitchen", 7).await?;
    launched(&bob.login, "kitchen", 9).await?;
    let mut record = BoxRecord::first_where(BoxRecord::machine.eq("alice-kitchen-7"))
        .await?
        .expect("a Box");
    update!(record {
        target_state: TargetState::Closed
    })
    .await?;
    const SAID: &str = "GitHub did not answer, so what other people launched in some repositories is not shown.";

    let others = app.get("/?view=others").with_cookies_from(&alice).await;
    assert!(machines_of(&others).is_empty());
    others
        .assert_inertia()
        .component("Dashboard")
        .equals("github_error", SAID)
        .etc();

    app.get("/jobs")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .component("Jobs/Index")
        .has_count("past", 1)
        .equals("past.0.id", mine.id)
        .equals("github_error", SAID)
        .etc();

    let own = app.get("/?view=mine").with_cookies_from(&alice).await;
    assert_eq!(machines_of(&own), ["alice-kitchen-7"]);
    own.assert_inertia()
        .equals("github_error", Value::Null)
        .equals("boxes.0.issue_state", "closed")
        .equals("boxes.0.title", "Recorded title 7")
        .etc();

    Ok(())
}

#[laravel::test(app = live_app)]
async fn github_says_who_may_reach_a_box_and_its_failure_never_allows(app: Application) -> laravel::Result<()> {
    let processes = pairing_sc(&["bob-kitchen-9", "bob-tools-9", "bob-infra-9", "bob-down-9"]);
    let _http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .with("api.github.com/repos/moyn-dev/*/issues/*", 404)
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            json!({ "permissions": { "pull": true, "triage": true, "push": false, "maintain": false, "admin": false } }),
        )
        .with(
            "api.github.com/repos/moyn-dev/tools",
            json!({ "permissions": { "pull": true, "push": true, "admin": false } }),
        )
        .with(
            "api.github.com/repos/moyn-dev/infra",
            json!({ "permissions": { "pull": true, "maintain": true } }),
        )
        .with("api.github.com/repos/moyn-dev/down", 502)
        .prevent_stray_requests();
    let alice = alice_through_github(&app).await;
    let bob = create!(User::factory() { login: "bob" }).await?;
    for repo in ["kitchen", "tools", "infra", "down"] {
        launched(&bob.login, repo, 9).await?;
    }
    let machine = |repo: &str| format!("{}-{repo}-9", bob.login);

    for repo in ["tools", "infra"] {
        app.get(format!("/boxes/{}/terminal", machine(repo)))
            .with_cookies_from(&alice)
            .await
            .assert_ok();
    }
    app.post(format!("/boxes/{}/pairing", machine("tools")))
        .with_cookies_from(&alice)
        .await
        .assert_redirect_to(format!("/boxes/{}/pairing", machine("tools")));
    assert_eq!(pairings_asked(&processes), 1);

    for path in ["terminal", "pairing"] {
        app.get(format!("/boxes/{}/{path}", machine("kitchen")))
            .with_cookies_from(&alice)
            .await
            .assert_not_found();
        app.get(format!("/boxes/{}/{path}", machine("down")))
            .with_cookies_from(&alice)
            .await
            .assert_server_error();
    }
    app.post(format!("/boxes/{}/pairing", machine("kitchen")))
        .with_cookies_from(&alice)
        .await
        .assert_not_found();
    app.post(format!("/boxes/{}/pairing", machine("down")))
        .with_cookies_from(&alice)
        .await
        .assert_server_error();
    assert_eq!(pairings_asked(&processes), 1);

    let others = app.get("/?view=others").with_cookies_from(&alice).await;
    let reach: Vec<(String, bool)> = others
        .assert_inertia()
        .prop("boxes")
        .and_then(Value::as_array)
        .expect("a list of Boxes")
        .iter()
        .map(|row| {
            (
                row["target"]["label"].as_str().unwrap_or_default().to_owned(),
                row["reach"] == json!(true),
            )
        })
        .collect();
    let mut reach = reach;
    reach.sort();
    assert_eq!(
        reach,
        [
            ("moyn-dev/infra#9".to_owned(), true),
            ("moyn-dev/kitchen#9".to_owned(), false),
            ("moyn-dev/tools#9".to_owned(), true),
        ]
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_persons_own_boxes_and_deleted_boxes_need_no_github_token(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing(&["bob-kitchen-7"]);
    let (bob, _, _) = everyones_boxes(&app).await?;
    let mut record = BoxRecord::first_where(BoxRecord::machine.eq("bob-kitchen-7"))
        .await?
        .expect("a Box");
    update!(record {
        target_state: TargetState::Merged
    })
    .await?;
    let archive = |user: &User, file: &'static str| {
        create!(Archive {
            file: file,
            machine: format!("{}-kitchen-1", user.login),
            user_id: user.id,
            owner: "moyn-dev",
            repo: "kitchen",
            kind: "issues",
            number: 1_u64,
            branch: "issues/1",
            launched_at: laravel::now(),
            bytes: 1_u64,
            tar_sha256: "0".repeat(64),
            tar_bytes: 1_u64,
            deleted_at: laravel::now(),
        })
    };
    archive(&user("bob").await?, "bob.tar.zst").await?;
    // A token is kept for an hour; a launch takes it sooner.
    app.travel(61.minutes());

    let mine = app.get("/?view=mine").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&mine), ["bob-kitchen-7"]);
    mine.assert_inertia()
        .equals("boxes.0.issue_state", "merged")
        .equals("boxes.0.title", "Recorded title 7")
        .etc();
    app.get("/?view=deleted")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .component("Dashboard")
        .has_count("archives", 1)
        .etc();

    app.get("/?view=others")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/");
    archive(&user("carol").await?, "carol.tar.zst").await?;
    app.get("/?view=deleted")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_pairing_link_asked_for_later_is_on_the_boxs_hostname_when_it_has_one(
    app: Application,
) -> laravel::Result<()> {
    let named = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let listed = named.clone();
    let _processes = process::fake()
        .with("sc ls --json *", move |_: &process::Invocation| {
            let mut entry = json!({
                "name": "bob-kitchen-7", "kind": "machine", "state": "running", "privateIP": "10.0.0.5",
                "defaultPort": 3773,
            });
            if listed.load(std::sync::atomic::Ordering::SeqCst) {
                entry["publicHostnames"] = json!(["bob-kitchen-7.boxes.example.dev"]);
            }
            process::result()
                .output(json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [entry] }] }).to_string())
        })
        .with(
            "sc connect -q *box.sh pair*",
            format!(
                "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\nApp link: t3code://pair?pairingUrl=http%3A%2F%2F0.0.0.0%3A3773%2Fpair%23token%3D{PAIRING_TOKEN}\n"
            )
            .as_str(),
        )
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes();
    let (bob, _, _) = everyones_boxes(&app).await?;

    for (has_hostname, origin) in [
        (true, "https://bob-kitchen-7.boxes.example.dev"),
        (false, "http://10.0.0.5:3773"),
    ] {
        named.store(has_hostname, std::sync::atomic::Ordering::SeqCst);
        let asked = app.post("/boxes/bob-kitchen-7/pairing").with_cookies_from(&bob).await;
        app.get("/boxes/bob-kitchen-7/pairing")
            .with_cookies_from(&asked)
            .await
            .assert_inertia()
            .equals("links.pairing_url", format!("{origin}/pair#token={PAIRING_TOKEN}"))
            .equals(
                "links.app_link",
                format!(
                    "t3code://pair?pairingUrl={}%2Fpair%23token%3D{PAIRING_TOKEN}",
                    origin.replace(':', "%3A").replace('/', "%2F")
                ),
            )
            .etc();
    }

    Ok(())
}

/// The Dashboard's views (#428): Bob's running Box and the one he is launching are active, his
/// stopped Box is only among all of his, Carol's is among others', and his archive is deleted.
#[laravel::test(app = simulated_app)]
async fn each_dashboard_view_lists_its_boxes_with_a_count_per_view(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing(&["bob-kitchen-7", "carol-kitchen-9"]);
    let (bob, _carol, _dave) = everyones_boxes(&app).await?;
    let stopped = launched("bob", "kitchen", 9).await?;
    let mut launching = launched("bob", "kitchen", 8).await?;
    update!(launching {
        state: JobState::Running
    })
    .await?;
    let bob_user = user("bob").await?;
    create!(Archive {
        file: "bob.tar.zst",
        machine: "bob-kitchen-1",
        user_id: bob_user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 1_u64,
        branch: "issues/1",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        deleted_at: laravel::now(),
    })
    .await?;
    keep_listing().await;
    let counts = json!({ "active": 2, "mine": 3, "others": 1, "deleted": 1 });
    // A count reads what GitHub last said of the repository, which listing others' Boxes asks.
    app.get("/?view=others").with_cookies_from(&bob).await;

    let active = app.get("/").with_cookies_from(&bob).await;
    let mut shown = machines_of(&active);
    shown.sort();
    assert_eq!(shown, ["bob-kitchen-7", "bob-kitchen-8"]);
    active
        .assert_inertia()
        .component("Dashboard")
        .equals("view", "active")
        .equals("counts", counts.clone())
        .etc();
    let named = app.get("/?view=active").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&named).len(), 2);

    let mine = app.get("/?view=mine").with_cookies_from(&bob).await;
    let mut shown = machines_of(&mine);
    shown.sort();
    assert_eq!(shown, ["bob-kitchen-7", "bob-kitchen-8", stopped.machine.as_str()]);
    mine.assert_inertia().equals("counts", counts.clone()).etc();

    let others = app.get("/?view=others").with_cookies_from(&bob).await;
    assert_eq!(machines_of(&others), ["carol-kitchen-9"]);
    others.assert_inertia().equals("counts", counts.clone()).etc();

    let deleted = app.get("/?view=deleted").with_cookies_from(&bob).await;
    assert!(machines_of(&deleted).is_empty());
    deleted
        .assert_inertia()
        .equals("view", "deleted")
        .equals("archives.0.machine", "bob-kitchen-1")
        .equals("counts", counts)
        .etc();

    Ok(())
}

/// Without a GitHub token the Dashboard still renders the person's own Boxes, and does not count
/// what only GitHub could tell.
#[laravel::test(app = simulated_app)]
async fn the_dashboard_counts_others_only_with_a_github_token(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing(&["bob-kitchen-7"]);
    let (bob, _carol, _dave) = everyones_boxes(&app).await?;
    drop(bob);
    let user = user("bob").await?;

    app.get("/")
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Dashboard")
        .equals(
            "counts",
            json!({ "active": 1, "mine": 1, "others": null, "deleted": null }),
        )
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_old_box_list_redirects_to_the_dashboard_with_its_view(app: Application) -> laravel::Result<()> {
    let bob = sign_in(&app, "bob").await;
    for (old, new) in [
        ("/boxes", "/?view=mine"),
        ("/boxes?view=others", "/?view=others"),
        ("/boxes?view=deleted", "/?view=deleted"),
        ("/boxes?view=nonsense", "/?view=mine"),
    ] {
        app.get(old).with_cookies_from(&bob).await.assert_redirect_to(new);
    }

    Ok(())
}

/// The page once `holds` for it, as work behind the page finishes, for ten seconds at most.
async fn until(mut page: impl AsyncFnMut() -> TestResponse, holds: impl Fn(&TestResponse) -> bool) -> TestResponse {
    for _ in 0..1000 {
        let shown = page().await;
        if holds(&shown) {
            return shown;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    panic!("the page never showed what was waited for");
}

/// The Dashboard renders the Machine states `sc ls` last gave (#567): it runs no `sc`, and old
/// states carry their age.
#[laravel::test(app = simulated_app)]
async fn the_dashboard_shows_the_kept_states_and_their_age_without_running_sc(app: Application) -> laravel::Result<()> {
    let listed = sc_listing(&["bob-kitchen-7"]);
    let (bob, _, _) = everyones_boxes(&app).await?;
    keep_listing().await;
    drop(listed);
    let processes = process::fake().prevent_stray_processes();

    let shown = app.get("/?view=mine").with_cookies_from(&bob).await;
    shown
        .assert_inertia()
        .equals("boxes.0.state", "running")
        .equals("states_refreshing", false)
        .equals("sandcastle_error", Value::Null)
        .etc();
    let as_of = shown.assert_inertia().prop("states_as_of").cloned();
    assert!(as_of.as_ref().is_some_and(Value::is_string));
    processes.assert_nothing_ran();

    // Old states keep their age, and `sc ls` is asked behind the page. Here it fails, which the
    // page says next to the last states it has.
    app.travel(50.seconds());
    let old = app.get("/?view=mine").with_cookies_from(&bob).await;
    old.assert_inertia()
        .equals("boxes.0.state", "running")
        .equals("states_refreshing", true)
        .etc();
    // The page shows the age by its own clock, from when Sandcastle gave the states.
    assert_eq!(old.assert_inertia().prop("states_as_of").cloned(), as_of);
    until(
        async || app.get("/?view=mine").with_cookies_from(&bob).await,
        |page| {
            page.assert_inertia()
                .prop("sandcastle_error")
                .is_some_and(Value::is_string)
        },
    )
    .await
    .assert_inertia()
    .equals("boxes.0.state", "running")
    .equals(
        "sandcastle_error",
        "Sandcastle did not answer lately, so the states of the Boxes are the last it gave.",
    )
    .etc();

    Ok(())
}

/// Without a kept listing the Dashboard answers at once with unknown states, and lists the
/// Machines behind the page for its next load.
#[laravel::test(app = simulated_app)]
async fn without_a_kept_listing_the_dashboard_answers_at_once_and_lists_behind_it(
    app: Application,
) -> laravel::Result<()> {
    let processes = sc_listing(&["bob-kitchen-7"]);
    let (bob, _, _) = everyones_boxes(&app).await?;

    let shown = app.get("/?view=mine").with_cookies_from(&bob).await;
    shown
        .assert_inertia()
        .equals("boxes.0.state", "unknown")
        .equals("states_refreshing", true)
        .equals("sandcastle_error", Value::Null)
        .etc();

    until(
        async || app.get("/?view=mine").with_cookies_from(&bob).await,
        |page| page.assert_inertia().prop("boxes.0.state") == Some(&json!("running")),
    )
    .await
    .assert_inertia()
    .equals("states_refreshing", false)
    .etc();
    processes.assert_ran_times(&format!("sc ls --json {PROJECT}"), 1);

    Ok(())
}

/// GitHub as `alice_through_github` meets it, with `moyn-dev/kitchen` answering `kitchen`: `200`
/// lets Alice read it, `404` says her access is gone, and anything else is GitHub failing.
fn github_reading_kitchen(kitchen: &Arc<AtomicU16>) -> client::HttpFake {
    let kitchen = kitchen.clone();
    client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            move |_: &client::Request| match kitchen.load(Ordering::SeqCst) {
                200 => client::response().json(json!({ "permissions": { "pull": true, "push": false } })),
                status => client::response().status(status),
            },
        )
        .prevent_stray_requests()
}

/// Counting others' Boxes waits for no GitHub (#567): the page shows the number a count behind
/// it stored, and without one the count is not known, never a guess. With the listing and the
/// number kept, the Dashboard runs no `sc` and asks GitHub nothing.
#[laravel::test(app = live_app)]
async fn the_dashboard_counts_others_boxes_from_stored_numbers_and_asks_github_nothing(
    app: Application,
) -> laravel::Result<()> {
    let listed = sc_listing(&["alice-kitchen-7", "bob-kitchen-9"]);
    let http = github_reading_kitchen(&Arc::new(AtomicU16::new(200)));
    let alice = alice_through_github(&app).await;
    let bob = User::factory().create().await?;
    launched("alice", "kitchen", 7).await?;
    launched(&bob.login, "kitchen", 9).await?;
    keep_listing().await;
    drop(listed);
    let processes = process::fake().prevent_stray_processes();
    let asks_kitchen = |request: &client::Request| request.url().ends_with("/repos/moyn-dev/kitchen");

    let first = app.get("/").with_cookies_from(&alice).await;
    first.assert_inertia().equals("counts.others", Value::Null).etc();
    let counted = until(
        async || app.get("/").with_cookies_from(&alice).await,
        |page| page.assert_inertia().prop("counts.others") == Some(&json!(1)),
    )
    .await;
    counted.assert_inertia().equals("boxes.0.state", "running").etc();

    let asked = http.sent().iter().filter(|request| asks_kitchen(request)).count();
    app.get("/")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("counts.others", 1)
        .equals("boxes.0.machine", "alice-kitchen-7")
        .etc();
    assert_eq!(
        http.sent().iter().filter(|request| asks_kitchen(request)).count(),
        asked
    );
    processes.assert_nothing_ran();

    Ok(())
}

/// A stored number is for counts alone: once GitHub says Alice may no longer read the
/// repository, the list of others' Boxes and their status hide Bob's Box, although the number
/// stored before still counts it.
#[laravel::test(app = live_app)]
async fn a_person_whose_access_is_gone_sees_no_others_rows_whatever_a_count_stored(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc_listing(&["alice-kitchen-7", "bob-kitchen-9"]);
    let kitchen = Arc::new(AtomicU16::new(200));
    let _http = github_reading_kitchen(&kitchen);
    let alice = alice_through_github(&app).await;
    let bob = User::factory().create().await?;
    launched(&bob.login, "kitchen", 9).await?;
    keep_listing().await;
    let bobs = format!("{}-kitchen-9", bob.login);
    let others = app.get("/?view=others").with_cookies_from(&alice).await;
    assert_eq!(machines_of(&others), [bobs.as_str()]);

    kitchen.store(404, Ordering::SeqCst);
    app.get("/")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("counts.others", 1)
        .etc();
    let others = app.get("/?view=others").with_cookies_from(&alice).await;
    assert!(machines_of(&others).is_empty());
    others.assert_dont_see(&bobs);
    app.get(format!("/boxes/{bobs}/status"))
        .with_cookies_from(&alice)
        .await
        .assert_status(404);

    Ok(())
}

/// Alice's count of others' Boxes, once the work behind the page made it `others`.
async fn counted_others(app: &Application, alice: &TestResponse, others: Value) -> TestResponse {
    until(
        async || app.get("/").with_cookies_from(alice).await,
        |page| page.assert_inertia().prop("counts.others") == Some(&others),
    )
    .await
}

/// A tab left open on the Dashboard reloads `attention` and the counts every 15 seconds (#567).
/// The poll runs no `sc` and waits for no GitHub: it gives the stored counts with the time they
/// were counted and counts again behind them, so the counts of an idle tab follow GitHub.
#[laravel::test(app = live_app)]
async fn the_attention_poll_gives_the_stored_counts_and_counts_again_behind_them(
    app: Application,
) -> laravel::Result<()> {
    let processes = sc_listing(&["alice-kitchen-7"]);
    let kitchen = Arc::new(AtomicU16::new(200));
    let _http = github_reading_kitchen(&kitchen);
    let alice = alice_through_github(&app).await;
    let bob = User::factory().create().await?;
    launched("alice", "kitchen", 7).await?;
    launched(&bob.login, "kitchen", 9).await?;
    keep_listing().await;
    let page = counted_others(&app, &alice, json!(1)).await;
    let poll = ["attention", "counts", "counts_as_of"];
    let polled = page.assert_inertia().reload_only(&poll).await;
    polled
        .equals("counts.active", 1)
        .equals("counts.others", 1)
        .missing("boxes")
        .etc();
    assert!(polled.prop("counts_as_of").is_some_and(Value::is_string));

    kitchen.store(404, Ordering::SeqCst);
    app.travel(31.seconds());
    let mut others = None;
    for _ in 0..1000 {
        others = page
            .assert_inertia()
            .reload_only(&poll)
            .await
            .prop("counts.others")
            .cloned();
        if others == Some(json!(0)) {
            break;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    assert_eq!(others, Some(json!(0)));
    // Time for a listing behind a poll to run, were there one.
    laravel::task::sleep(200.milliseconds()).await;
    processes.assert_ran_times(&format!("sc ls --json {PROJECT}"), 1);

    Ok(())
}

/// Counts of others' Boxes are numbers counted with live answers (#567): once Alice's access
/// went, a Box someone else launches in that repository is in no number she sees, neither the
/// one stored before nor the one counted after.
#[laravel::test(app = live_app)]
async fn a_box_launched_after_a_revocation_never_changes_the_count(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing(&[]);
    let kitchen = Arc::new(AtomicU16::new(200));
    let _http = github_reading_kitchen(&kitchen);
    let alice = alice_through_github(&app).await;
    let bob = User::factory().create().await?;
    launched(&bob.login, "kitchen", 9).await?;
    keep_listing().await;
    counted_others(&app, &alice, json!(1)).await;

    kitchen.store(404, Ordering::SeqCst);
    let carol = User::factory().create().await?;
    launched(&carol.login, "kitchen", 11).await?;
    app.get("/")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("counts.others", 1)
        .etc();

    app.travel(31.seconds());
    counted_others(&app, &alice, json!(0)).await;
    app.get("/")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("counts.others", 0)
        .etc();

    Ok(())
}

/// Stored counts are shown for five minutes at most, the web terminal's GitHub tolerance: while
/// GitHub fails to answer, older numbers are not shown and the count is not known.
#[laravel::test(app = live_app)]
async fn counts_older_than_five_minutes_are_not_shown(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing(&[]);
    let kitchen = Arc::new(AtomicU16::new(200));
    let _http = github_reading_kitchen(&kitchen);
    let alice = alice_through_github(&app).await;
    let bob = User::factory().create().await?;
    launched(&bob.login, "kitchen", 9).await?;
    keep_listing().await;
    counted_others(&app, &alice, json!(1)).await;

    kitchen.store(502, Ordering::SeqCst);
    app.travel(4.minutes());
    app.get("/")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("counts.others", 1)
        .etc();
    app.travel(61.seconds());
    app.get("/")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("counts.others", Value::Null)
        .etc();

    Ok(())
}

/// The names and states of the kept listing.
async fn kept_states() -> laravel::Result<Vec<(String, MachineState)>> {
    Ok(sc::kept()
        .await?
        .machines
        .unwrap_or_default()
        .into_iter()
        .map(|machine| (machine.name, machine.state))
        .collect())
}

/// A listing asked for before the kept one never replaces it, and a failed one leaves it as it
/// is: both may end after a newer listing was kept (#567).
#[laravel::test(app = simulated_app)]
async fn an_older_or_failed_listing_never_replaces_a_newer_one(app: Application) -> laravel::Result<()> {
    let start = Timestamp::from(laravel::now());
    let newer = start + 1.minute();
    let running = vec![("bob-kitchen-7".to_owned(), MachineState::Running)];
    let listed = sc_listing(&["bob-kitchen-7"]);
    app.travel_to(newer);
    keep_listing().await;
    drop(listed);

    let listed = sc_listing(&[]);
    app.travel_to(start);
    keep_listing().await;
    drop(listed);
    assert_eq!(kept_states().await?, running);
    assert_eq!(sc::kept().await?.observed_at, Some(newer));

    let _failing = process::fake().prevent_stray_processes();
    app.travel_to(newer + 1.minute());
    keep_listing().await;
    let kept = sc::kept().await?;
    assert_eq!(kept.observed_at, Some(newer));
    assert_eq!(kept.failed_at, Some(newer + 1.minute()));
    assert_eq!(kept_states().await?, running);

    Ok(())
}

/// A listing's read, compare and write hold a short lock (#567): while another writer holds it, a
/// listing is not kept, so two writers never interleave and the older one never writes last.
#[laravel::test(app = simulated_app)]
async fn a_listing_is_kept_only_under_the_listing_lock(app: Application) -> laravel::Result<()> {
    let listed = sc_listing(&["bob-kitchen-7"]);
    keep_listing().await;
    drop(listed);
    let first = sc::kept().await?.observed_at;
    let running = vec![("bob-kitchen-7".to_owned(), MachineState::Running)];

    let writer = laravel::cache::store("database")?.lock(&format!("sc-listing:{PROJECT}:keeping"), 10.minutes());
    assert!(writer.acquire().await?);
    let _listed = sc_listing(&[]);
    app.travel(1.minute());
    keep_listing().await;
    assert_eq!(kept_states().await?, running);
    assert_eq!(sc::kept().await?.observed_at, first);

    writer.release().await?;
    keep_listing().await;
    assert!(kept_states().await?.is_empty());

    Ok(())
}

/// Whether a new `sc ls` is due is measured from when the last one ended, success or failure
/// (#567): a listing that took 25 seconds and ended just now is not asked for again, so a page
/// that follows its refresh does not start a second one at once.
#[laravel::test(app = simulated_app)]
async fn a_listing_that_just_ended_is_not_due_however_long_it_took(app: Application) -> laravel::Result<()> {
    let (bob, _, _) = everyones_boxes(&app).await?;
    app.freeze_time();
    let slow = |listed: Option<&'static [&'static str]>| {
        let app = app.clone();
        process::fake()
            .with("sc ls --json *", move |_: &process::Invocation| {
                app.travel(25.seconds());
                match listed {
                    Some(running) => process::result().output(listing(running)),
                    None => process::result().exit_code(1),
                }
            })
            .prevent_stray_processes()
    };

    let listed = slow(Some(&["bob-kitchen-7"]));
    keep_listing().await;
    drop(listed);
    let kept = sc::kept().await?;
    assert_eq!(kept.age(), Some(25));
    assert!(!kept.due());
    let processes = process::fake().prevent_stray_processes();
    app.get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("boxes.0.state", "running")
        .equals("states_refreshing", false)
        .etc();
    drop(processes);

    app.travel(16.seconds());
    assert!(sc::kept().await?.due());
    let failing = slow(None);
    keep_listing().await;
    drop(failing);
    let kept = sc::kept().await?;
    assert!(kept.failed_at.is_some());
    assert!(!kept.due());
    let processes = process::fake().prevent_stray_processes();
    app.get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("states_refreshing", false)
        .etc();
    processes.assert_nothing_ran();

    Ok(())
}

/// A view that lists others' Boxes or archives with live answers stores the number it found
/// (#567): once Alice's access went, the Others and Deleted views find none of Bob's, and the
/// attention poll after them says 0, not the higher number counted before.
#[laravel::test(app = live_app)]
async fn a_live_others_or_deleted_view_stores_the_number_it_found(app: Application) -> laravel::Result<()> {
    let _processes = sc_listing(&[]);
    let kitchen = Arc::new(AtomicU16::new(200));
    let _http = github_reading_kitchen(&kitchen);
    let alice = alice_through_github(&app).await;
    let bob = User::factory().create().await?;
    launched(&bob.login, "kitchen", 9).await?;
    create!(Archive {
        file: "bob.tar.zst",
        machine: format!("{}-kitchen-1", bob.login),
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 1_u64,
        branch: "issues/1",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        deleted_at: laravel::now(),
    })
    .await?;
    keep_listing().await;
    counted_others(&app, &alice, json!(1))
        .await
        .assert_inertia()
        .equals("counts.deleted", 1)
        .etc();
    let poll = ["attention", "counts", "counts_as_of"];

    kitchen.store(404, Ordering::SeqCst);
    let others = app.get("/?view=others").with_cookies_from(&alice).await;
    assert!(machines_of(&others).is_empty());
    others.assert_inertia().equals("counts.others", 0).etc();
    others
        .assert_inertia()
        .reload_only(&poll)
        .await
        .equals("counts.others", 0)
        .equals("counts.deleted", 1)
        .etc();

    let deleted = app.get("/?view=deleted").with_cookies_from(&alice).await;
    deleted
        .assert_inertia()
        .has_count("archives", 0)
        .equals("counts.deleted", 0)
        .etc();
    deleted
        .assert_inertia()
        .reload_only(&poll)
        .await
        .equals("counts.others", 0)
        .equals("counts.deleted", 0)
        .etc();

    Ok(())
}

/// Active lists the person's Boxes that the kept states say run. When none does, its refresh
/// still runs behind the page (#567), so the page reloads its rows and a Box started elsewhere
/// appears without a reload.
#[laravel::test(app = simulated_app)]
async fn an_empty_active_view_still_waits_for_the_refresh_it_started(app: Application) -> laravel::Result<()> {
    let (bob, _, _) = everyones_boxes(&app).await?;
    let listed = sc_listing(&[]);
    keep_listing().await;
    drop(listed);
    app.travel(50.seconds());

    let processes = sc_listing(&["bob-kitchen-7"]);
    app.get("/")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("boxes", json!([]))
        .equals("states_refreshing", true)
        .etc();
    until(
        async || app.get("/").with_cookies_from(&bob).await,
        |page| page.assert_inertia().prop("boxes.0.state") == Some(&json!("running")),
    )
    .await;
    drop(processes);

    Ok(())
}
