#[path = "support/github_app.rs"]
mod github_app_support;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use app::models::{BoxRecord, CliToken, Job, JobKind, JobState, User};
use laravel::cache;
use laravel::db;
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use laravel::db::sqlx::{self, ConnectOptions};
use laravel::http::client;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const KITCHEN: &str = "https://kitchen.example.dev";
const PROJECT: &str = "/sc/acme/boxes";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

fn person(login: &str) -> Vec<(&'static str, String)> {
    vec![
        ("token", SIMULATE_TOKEN.to_owned()),
        ("login", login.to_owned()),
        ("read", "moyn-dev/kitchen".to_owned()),
        ("issues", "moyn-dev/kitchen#7".to_owned()),
        ("pulls", "moyn-dev/kitchen#8".to_owned()),
    ]
}

async fn sign_in(app: &Application, login: &str) -> TestResponse {
    app.post("/auth/simulate").form(person(login)).await
}

/// A fake Launch Project: `sc create` adds the Machine that `sc ls` lists, and every Box answers
/// the launch's connections as one that went well.
fn sc() -> (ProcessFake, Arc<Mutex<Vec<String>>>) {
    let machines = Arc::new(Mutex::new(Vec::<String>::new()));
    let listed = machines.clone();
    let created = machines.clone();

    let processes = process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let entries: Vec<Value> = listed
                .lock()
                .unwrap()
                .iter()
                .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
                .collect();
            process::result().output(json!({ "listings": [{ "path": PROJECT, "entries": entries }] }).to_string())
        })
        .with("sc create *", move |invocation: &Invocation| {
            let path = invocation.command().split(' ').nth(2).unwrap_or_default();
            let name = path.rsplit('/').next().unwrap_or_default().to_owned();
            created.lock().unwrap().push(name);
            process::result().output("Machine created.\n")
        })
        .with("sc connect -q * -- true", "")
        .with("sc connect -q * tar -x -C *", "")
        .with(
            "sc connect -q *box.sh secrets*",
            "== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\nline one\nline two\n== 5. pairing\n\
             Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=abc\nApp link: t3code://pair?token=abc\n",
        )
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes();

    (processes, machines)
}

fn creates(processes: &ProcessFake) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().starts_with("sc create"))
        .count()
}

/// What `sc` gets when it starts a sign-in.
async fn begin(app: &Application, bearer: Option<&str>) -> Value {
    let mut request = app
        .post("/api/cli/sign-ins")
        .json(json!({ "name": "  sc on laptop  " }));
    if let Some(bearer) = bearer {
        request = request.token(bearer);
    }

    request.await.assert_created().json()
}

async fn poll(app: &Application, secret: &str) -> TestResponse {
    app.post("/api/cli/sign-ins/poll")
        .json(json!({ "secret": secret }))
        .await
}

async fn approve(app: &Application, browser: &TestResponse, code: &str) -> TestResponse {
    app.post("/cli").with_cookies_from(browser).form([("code", code)]).await
}

/// A browser signs in as `login`, approves a new CLI sign-in, and the CLI collects its token.
async fn cli_token(app: &Application, login: &str) -> String {
    let browser = sign_in(app, login).await;
    let started = begin(app, None).await;
    approve(app, &browser, started["user_code"].as_str().unwrap())
        .await
        .assert_ok();

    poll(app, started["secret"].as_str().unwrap()).await.assert_ok().json()["token"]
        .as_str()
        .expect("a newly minted token")
        .to_owned()
}

async fn launch(app: &Application, token: &str, target: &str) -> TestResponse {
    app.post("/api/cli/launches")
        .token(token)
        .json(json!({ "target": target }))
        .await
}

#[laravel::test(app = simulated_app)]
async fn sc_signs_in_launches_follows_the_job_and_reconnects_without_github(app: Application) -> laravel::Result<()> {
    let (processes, _) = sc();
    let browser = sign_in(&app, "bob").await;

    let started = begin(&app, Some("not-a-token")).await;
    let code = started["user_code"].as_str().unwrap().to_owned();
    let secret = started["secret"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 9, "{code}");
    assert!(
        code.chars().all(|c| c == '-' || "BCDFGHJKLMNPQRSTVWXZ".contains(c)),
        "{code}"
    );
    assert!(secret.len() >= 43, "{secret}");
    assert_eq!(started["url"], format!("{KITCHEN}/cli"), "the link carries no code");
    assert_eq!(started["url_complete"], format!("{KITCHEN}/cli?code={code}"));
    assert_eq!(started["interval"], 2);
    assert_eq!(started["expires_in"], 600);

    app.get("/cli")
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Cli/Approve")
        .equals("state", "enter_code")
        .equals("sign_in", Value::Null)
        .equals("code", Value::Null);
    poll(&app, &secret)
        .await
        .assert_ok()
        .assert_exact_json(json!({ "state": "pending" }));

    let approved = approve(&app, &browser, &code.replace('-', "").to_lowercase()).await;
    approved
        .assert_ok()
        .assert_inertia()
        .component("Cli/Approve")
        .equals("state", "approved")
        .equals("sign_in.name", "sc on laptop");
    approve(&app, &approved, &code)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("state", "approved");
    // The GitHub token left the browser's session with the approval.
    app.get("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&approved)
        .await
        .assert_redirect_to("/");

    let collected = poll(&app, &secret).await;
    collected
        .assert_ok()
        .assert_json(json!({ "state": "approved", "login": "bob" }));
    let token = collected.json()["token"].as_str().expect("a token").to_owned();
    poll(&app, &secret)
        .await
        .assert_not_found()
        .assert_json_path_where("error", |error: String| !error.is_empty());

    let launched = launch(&app, &token, "kitchen#7").await;
    launched.assert_status(202).assert_json(json!({
        "state": "launching",
        "kind": "launch",
        "machine": "bob-kitchen-7",
        "path": format!("{PROJECT}/bob-kitchen-7"),
        "url": format!("{KITCHEN}/moyn-dev/kitchen/issues/7"),
    }));
    let job = launched.json()["job"].as_u64().expect("a job id");
    assert_eq!(creates(&processes), 1);

    let log = app
        .get(format!("/api/cli/jobs/{job}"))
        .token(&token)
        .header("accept", "application/json")
        .await;
    log.assert_ok().assert_json(json!({
        "id": job,
        "state": JobState::Done,
        "machine": "bob-kitchen-7",
        "exit": 0,
        "failure": null,
    }));
    let body = log.json();
    let lines = body["lines"].as_array().unwrap();
    let texts: Vec<&str> = lines.iter().map(|line| line["text"].as_str().unwrap()).collect();
    let one = texts
        .iter()
        .position(|text| *text == "line one")
        .expect("the Box's output");
    assert_eq!(lines[one]["phase"], 4);
    assert!(
        body["phases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|phase| phase["n"] == 4 && phase["name"] == "box" && phase["outcome"] == "done"),
        "{body}"
    );

    let after = lines[one]["id"].as_u64().unwrap();
    let rest = app
        .get(format!("/api/cli/jobs/{job}?after={after}"))
        .token(&token)
        .header("accept", "application/json")
        .await
        .json();
    let rest = rest["lines"].as_array().unwrap();
    assert_eq!(rest.len(), lines.len() - one - 1);
    assert_eq!(rest[0]["text"], "line two");

    // What the Box is ready for answers at once, and the grant stays for the next launch.
    launch(&app, &token, "https://github.com/moyn-dev/kitchen/issues/7")
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "state": "ready",
            "machine": "bob-kitchen-7",
            "path": format!("{PROJECT}/bob-kitchen-7"),
            "url": format!("{KITCHEN}/moyn-dev/kitchen/issues/7"),
            "existing": true,
            "started": false,
            "note": "Box bob-kitchen-7 is ready already, so nothing was launched. Ask for a new Box to get another one.",
        }));
    launch(&app, &token, "moyn-dev/kitchen").await.assert_status(202);
    assert_eq!(creates(&processes), 2);

    Ok(())
}

/// Whether the grant an approved, uncollected sign-in holds is still in the cache. No GitHub
/// token may stay at rest once nothing can collect it.
async fn sign_in_grant_kept(secret: &str) -> laravel::Result<bool> {
    let hash: String = Sha256::digest(secret)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    cache::store("database")?
        .has(&format!("cli-grant:sign-in:{hash}"))
        .await
}

async fn bob() -> laravel::Result<User> {
    Ok(User::first_where(User::login.eq("bob")).await?.expect("bob signed in"))
}

async fn deleting(user: &User, machine: &str, repo: &str) -> laravel::Result<()> {
    busy(JobKind::Delete, user, machine, repo).await
}

async fn busy(kind: JobKind, user: &User, machine: &str, repo: &str) -> laravel::Result<()> {
    create!(Job {
        kind: kind,
        machine: machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: repo,
        state: JobState::Running,
    })
    .await?;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn one_grant_launches_both_boxes_when_two_launches_race(app: Application) {
    let (processes, _) = sc();
    let token = cli_token(&app, "bob").await;

    let (issue, repository) = tokio::join!(launch(&app, &token, "kitchen#7"), launch(&app, &token, "kitchen"));

    let mut statuses = [issue.status().as_u16(), repository.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [202, 202]);
    assert_eq!(creates(&processes), 2);
}

#[laravel::test(app = simulated_app)]
async fn a_refused_target_leaves_the_grant(app: Application) {
    let (processes, _) = sc();
    let token = cli_token(&app, "bob").await;

    launch(&app, &token, "kitchen#99").await.assert_status(422);
    launch(&app, &token, "kitchen#7").await.assert_status(202);
    assert_eq!(creates(&processes), 1);
}

#[laravel::test(app = simulated_app)]
async fn a_box_being_deleted_is_not_answered_as_launching(app: Application) -> laravel::Result<()> {
    let (processes, _) = sc();
    let token = cli_token(&app, "bob").await;
    let bob = bob().await?;
    deleting(&bob, "bob-kitchen-7", "kitchen").await?;
    create!(BoxRecord {
        machine: "bob-kitchen",
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
    })
    .await?;
    deleting(&bob, "bob-kitchen", "kitchen").await?;

    for (target, machine) in [("kitchen#7", "bob-kitchen-7"), ("kitchen", "bob-kitchen")] {
        launch(&app, &token, target)
            .await
            .assert_status(409)
            .assert_exact_json(json!({
                "error": format!("Box {machine} is being deleted. Try again when it is gone."),
            }));
    }
    assert_eq!(creates(&processes), 0);

    launch(&app, &token, "kitchen#8")
        .await
        .assert_status(202)
        .assert_json(json!({ "state": "launching", "kind": "launch", "machine": "bob-kitchen-pr8" }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_being_stopped_is_not_answered_as_launching(app: Application) -> laravel::Result<()> {
    let (processes, _) = sc();
    let token = cli_token(&app, "bob").await;
    busy(JobKind::Stop, &bob().await?, "bob-kitchen-7", "kitchen").await?;

    launch(&app, &token, "kitchen#7")
        .await
        .assert_status(409)
        .assert_exact_json(json!({
            "error": "Box bob-kitchen-7 is being stopped. Try again when it has stopped.",
        }));
    assert_eq!(creates(&processes), 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_token_unused_for_30_days_is_refused_and_deleted(app: Application) {
    let token = cli_token(&app, "bob").await;
    let use_token = || {
        app.get("/api/cli/jobs/0")
            .token(&token)
            .header("accept", "application/json")
    };

    app.travel(20.days());
    use_token().await.assert_not_found();
    app.travel(20.days());
    use_token().await.assert_not_found();
    app.assert_database_count("cli_tokens", 1).await;

    app.travel(31.days());
    use_token().await.assert_unauthorized();
    app.assert_database_count("cli_tokens", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn an_expired_sign_in_leaves_no_grant_behind(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, "bob").await;
    let started = begin(&app, None).await;
    let secret = started["secret"].as_str().unwrap();
    approve(&app, &browser, started["user_code"].as_str().unwrap())
        .await
        .assert_ok();
    assert!(sign_in_grant_kept(secret).await?, "the approval keeps a grant");

    app.travel(3.minutes());
    begin(&app, None).await;

    assert!(!sign_in_grant_kept(secret).await?);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn revoking_a_token_drops_the_grant_of_its_uncollected_renewal(app: Application) -> laravel::Result<()> {
    let token = cli_token(&app, "bob").await;
    let browser = sign_in(&app, "bob").await;
    let renewal = begin(&app, Some(&token)).await;
    let secret = renewal["secret"].as_str().unwrap();
    approve(&app, &browser, renewal["user_code"].as_str().unwrap())
        .await
        .assert_ok();
    assert!(sign_in_grant_kept(secret).await?, "the approval keeps a grant");

    app.delete("/api/cli/token")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_no_content();

    assert!(!sign_in_grant_kept(secret).await?);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_renewal_keeps_the_token_and_gives_it_a_new_grant(app: Application) {
    let (processes, _) = sc();
    let token = cli_token(&app, "bob").await;
    launch(&app, &token, "kitchen#7").await.assert_status(202);
    app.travel(61.minutes());
    launch(&app, &token, "kitchen").await.assert_status(428);

    let browser = sign_in(&app, "bob").await;
    let renewal = begin(&app, Some(&token)).await;
    approve(&app, &browser, renewal["user_code"].as_str().unwrap())
        .await
        .assert_ok();
    poll(&app, renewal["secret"].as_str().unwrap())
        .await
        .assert_ok()
        .assert_exact_json(json!({ "state": "approved", "login": "bob" }));

    launch(&app, &token, "kitchen")
        .await
        .assert_status(202)
        .assert_json(json!({
            "state": "launching",
            "machine": "bob-kitchen",
            "url": format!("{KITCHEN}/moyn-dev/kitchen"),
        }));
    assert_eq!(creates(&processes), 2);
}

#[laravel::test(app = simulated_app)]
async fn a_pull_request_number_launches_the_pull_request(app: Application) {
    let (_processes, _) = sc();
    let token = cli_token(&app, "bob").await;

    launch(&app, &token, "moyn-dev/kitchen#8")
        .await
        .assert_status(202)
        .assert_json(json!({
            "machine": "bob-kitchen-pr8",
            "url": format!("{KITCHEN}/moyn-dev/kitchen/pull/8"),
        }));
    launch(&app, &token, "kitchen#8").await.assert_ok().assert_json(json!({
        "state": "ready",
        "machine": "bob-kitchen-pr8",
        "url": format!("{KITCHEN}/moyn-dev/kitchen/pull/8"),
    }));
}

#[laravel::test(app = simulated_app)]
async fn a_revoked_token_is_refused(app: Application) {
    let token = cli_token(&app, "bob").await;

    app.delete("/api/cli/token")
        .token("not-a-token")
        .header("accept", "application/json")
        .await
        .assert_unauthorized();
    app.delete("/api/cli/token")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_no_content();

    launch(&app, &token, "kitchen#7").await.assert_unauthorized();
    app.delete("/api/cli/token")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_unauthorized();
}

/// As on the job's page (#302): its starter, and anyone who can read its repository.
#[laravel::test(app = simulated_app)]
async fn a_job_of_a_repository_the_person_cannot_read_is_not_found(app: Application) {
    let (_processes, _) = sc();
    let bob = cli_token(&app, "bob").await;
    let job = launch(&app, &bob, "kitchen#7").await.json()["job"].as_u64().unwrap();
    let alice = cli_token(&app, "alice").await;
    let browser = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "dave"),
            ("read", "moyn-dev/secret"),
        ])
        .await;
    let started = begin(&app, None).await;
    approve(&app, &browser, started["user_code"].as_str().unwrap()).await;
    let dave = poll(&app, started["secret"].as_str().unwrap()).await.json()["token"]
        .as_str()
        .unwrap()
        .to_owned();

    app.get(format!("/api/cli/jobs/{job}"))
        .token(&dave)
        .header("accept", "application/json")
        .await
        .assert_not_found()
        .assert_exact_json(json!({ "error": "There is no such thing, or you may not see it." }));
    app.get(format!("/api/cli/jobs/{job}"))
        .token(&alice)
        .header("accept", "application/json")
        .await
        .assert_ok()
        .assert_json(json!({ "id": job, "kind": "launch" }))
        .assert_json_missing_path("links");
    app.get(format!("/api/cli/jobs/{job}"))
        .token(&bob)
        .header("accept", "application/json")
        .await
        .assert_ok();
}

#[laravel::test(app = simulated_app)]
async fn an_expired_sign_in_is_gone(app: Application) {
    let browser = sign_in(&app, "bob").await;
    let started = begin(&app, None).await;
    let code = started["user_code"].as_str().unwrap();

    app.travel(11.minutes());

    poll(&app, started["secret"].as_str().unwrap())
        .await
        .assert_status(410)
        .assert_json_path_where("error", |error: String| !error.is_empty());
    approve(&app, &browser, code)
        .await
        .assert_status(410)
        .assert_inertia()
        .component("Cli/Approve")
        .equals("state", "expired");
}

#[laravel::test(app = simulated_app)]
async fn nobody_approves_the_renewal_of_another_persons_token(app: Application) {
    let token = cli_token(&app, "bob").await;
    let renewal = begin(&app, Some(&token)).await;
    let alice = sign_in(&app, "alice").await;

    approve(&app, &alice, renewal["user_code"].as_str().unwrap())
        .await
        .assert_forbidden();
    poll(&app, renewal["secret"].as_str().unwrap())
        .await
        .assert_exact_json(json!({ "state": "pending" }));
}

#[laravel::test(app = simulated_app)]
async fn a_headless_runner_approves_with_the_simulated_sign_in(app: Application) {
    let (_processes, _) = sc();
    let started = begin(&app, None).await;
    let mut form = person("bob");
    form.push(("cli_code", started["user_code"].as_str().unwrap().to_owned()));

    app.post("/auth/simulate")
        .form(form)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Cli/Approve")
        .equals("state", "approved");

    let collected = poll(&app, started["secret"].as_str().unwrap()).await;
    collected
        .assert_ok()
        .assert_json(json!({ "state": "approved", "login": "bob" }));
    let token = collected.json()["token"].as_str().unwrap().to_owned();
    launch(&app, &token, "kitchen#7").await.assert_status(202);
}

#[laravel::test(app = simulated_app)]
async fn a_wrong_code_shows_the_form_again_and_guessing_is_throttled(app: Application) {
    let browser = sign_in(&app, "bob").await;
    let started = begin(&app, None).await;

    for _ in 0..10 {
        approve(&app, &browser, "BBBB-BBBB")
            .await
            .assert_not_found()
            .assert_inertia()
            .component("Cli/Approve")
            .equals("state", "enter_code")
            .equals("sign_in", Value::Null)
            .satisfies("error", |error: String| {
                error.contains("Type the code your terminal shows")
            });
    }
    approve(&app, &browser, started["user_code"].as_str().unwrap())
        .await
        .assert_status(429);
    poll(&app, started["secret"].as_str().unwrap())
        .await
        .assert_exact_json(json!({ "state": "pending" }));
}

#[laravel::test(app = simulated_app)]
async fn a_target_sc_cannot_launch_is_refused_with_a_reason(app: Application) {
    let processes = process::fake().prevent_stray_processes();
    let token = cli_token(&app, "bob").await;

    launch(&app, &token, "other-org/thing#3")
        .await
        .assert_not_found()
        .assert_exact_json(json!({
            "error": "other-org/thing is not in moyn-dev, the organization this Kitchen launches for.",
        }));
    launch(&app, &token, "this is no target")
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "error": "This is not a GitHub URL or reference of a repository, an issue or a pull request.",
        }));
    launch(&app, &token, "kitchen#99")
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "error": "moyn-dev/kitchen#99 does not exist on GitHub." }));
    launch(&app, &token, "moyn-dev/secret").await.assert_not_found();
    processes.assert_nothing_ran();
}

#[laravel::test(app = simulated_app)]
async fn a_guest_signs_in_and_comes_back_to_the_approval(app: Application) {
    let started = begin(&app, None).await;
    let code = started["user_code"].as_str().unwrap();

    let guest = app.get("/cli").await;
    guest.assert_redirect();

    let signed_in = app
        .post("/auth/simulate")
        .with_cookies_from(&guest)
        .form(person("bob"))
        .await;
    signed_in.assert_redirect_to(format!("{KITCHEN}/cli"));

    app.get("/cli")
        .with_cookies_from(&signed_in)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("state", "enter_code");
    approve(&app, &signed_in, code)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("state", "approved");
}

fn github_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ])
        .create()
}

#[laravel::test(app = github_app)]
async fn a_grant_github_no_longer_accepts_sends_sc_to_sign_in_again(app: Application) -> laravel::Result<()> {
    // The Kitchen has its own App: without one it refuses a launch before it asks GitHub.
    github_app_support::installed(github_app_support::granted()).await?;
    let http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_bob", "refresh_token": "ghr_bob", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user/emails", 404)
        .with("api.github.com/user", json!({ "id": 4242, "login": "bob" }))
        .with("api.github.com/repos/moyn-dev/kitchen", 401)
        .prevent_stray_requests();
    let redirect = app.get("/auth/github/redirect").await;
    let location = redirect.header("location").expect("a redirect to GitHub").to_owned();
    let state = location.split("state=").nth(1).unwrap().split('&').next().unwrap();
    let browser = app
        .get(format!("/auth/github/callback?code=the-code&state={state}"))
        .with_cookies_from(&redirect)
        .await;

    let started = begin(&app, None).await;
    approve(&app, &browser, started["user_code"].as_str().unwrap())
        .await
        .assert_ok();
    let token = poll(&app, started["secret"].as_str().unwrap()).await.json()["token"]
        .as_str()
        .unwrap()
        .to_owned();

    for _ in 0..2 {
        launch(&app, &token, "kitchen#7")
            .await
            .assert_status(428)
            .assert_exact_json(json!({ "error": "github_token_needed" }));
    }
    let asked = http
        .sent()
        .iter()
        .filter(|request| request.url().contains("/repos/"))
        .count();
    assert_eq!(asked, 1, "the refused grant is not tried again");

    Ok(())
}

/// The approval asks GitHub with the person's token whether they are still a member. When that
/// token is rate limited the browser and the terminal both say so, and `sc` stops waiting.
async fn a_rate_limited_approval_says(app: &Application, limit: client::FakeResponse, sentence: &str) {
    app.travel_to("2026-12-07T14:00:20Z".parse::<laravel::time::Timestamp>().unwrap());
    let github = |membership: client::FakeHandler| {
        client::fake()
            .with(
                "github.com/login/oauth/access_token",
                json!({ "access_token": "ghu_bob", "refresh_token": "ghr_bob", "expires_in": 28800 }),
            )
            .with("api.github.com/user/memberships/orgs/moyn-dev", membership)
            .with("api.github.com/user", json!({ "id": 4242, "login": "bob" }))
            .prevent_stray_requests()
    };
    let browser = {
        let _http = github(json!({ "state": "active" }).into());
        let redirect = app.get("/auth/github/redirect").await;
        let location = redirect.header("location").expect("a redirect to GitHub").to_owned();
        let state = location.split("state=").nth(1).unwrap().split('&').next().unwrap();
        app.get(format!("/auth/github/callback?code=the-code&state={state}"))
            .with_cookies_from(&redirect)
            .await
    };
    let _http = github(limit.into());

    let started = begin(app, None).await;
    let secret = started["secret"].as_str().unwrap();
    poll(app, secret)
        .await
        .assert_ok()
        .assert_json(json!({ "state": "pending" }));
    let approval = approve(app, &browser, started["user_code"].as_str().unwrap()).await;

    approval.assert_status(503).assert_authenticated();
    approval
        .assert_inertia()
        .component("GitHubRateLimited")
        .equals("message", sentence);
    poll(app, secret)
        .await
        .assert_status(424)
        .assert_exact_json(json!({ "error": sentence }));
    poll(app, secret).await.assert_not_found();
    app.assert_database_count("cli_tokens", 0).await;
}

#[laravel::test(app = github_app)]
async fn a_rate_limited_approval_tells_the_browser_and_the_terminal_when_to_try_again(app: Application) {
    let reset: laravel::time::Timestamp = "2026-12-07T14:22:40Z".parse().unwrap();

    a_rate_limited_approval_says(
        &app,
        client::response()
            .status(403)
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset", &reset.as_second().to_string()),
        "GitHub's rate limit for your account is used up, so try again after 14:23 UTC, in 23 minutes.",
    )
    .await;
}

/// GitHub named no time, so the note for the poll holds none.
#[laravel::test(app = github_app)]
async fn a_rate_limited_approval_without_a_reset_time_tells_the_terminal_to_wait_a_few_minutes(app: Application) {
    a_rate_limited_approval_says(
        &app,
        client::response().status(403).header("x-ratelimit-remaining", "0"),
        "GitHub's rate limit for your account is used up, so try again in a few minutes.",
    )
    .await;
}

/// An application whose database commits, with a short busy timeout so that a test which waits
/// for the write lock takes a moment and not seconds.
fn committing_app() -> Application {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let file = std::env::temp_dir().join(format!(
        "kitchen-test-{}-{}.sqlite",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    ));

    app::testing::committing(&format!("sqlite://{}?mode=rwc&busy_timeout=300", file.display()))
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

/// The test's database file, removed when the test ends, however it ends.
struct OwnDatabase(String);

impl OwnDatabase {
    async fn of_this_test() -> laravel::Result<Self> {
        Ok(Self(
            db::query!("select file from pragma_database_list where name = 'main'")
                .scalar::<String>()
                .await?
                .expect("the test database is a file"),
        ))
    }
}

impl Drop for OwnDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
        }
    }
}

/// What the queue worker is to the server while it writes: another connection to the same
/// database, inside a write transaction. The lock is held until the connection is dropped.
async fn write_lock(database: &OwnDatabase) -> laravel::Result<SqliteConnection> {
    let mut writer = SqliteConnectOptions::new().filename(&database.0).connect().await?;
    sqlx::query("begin immediate").execute(&mut writer).await?;

    Ok(writer)
}

async fn last_used(token: &str) -> laravel::Result<Option<laravel::time::Timestamp>> {
    let hash: String = Sha256::digest(token).iter().map(|byte| format!("{byte:02x}")).collect();
    let token = CliToken::first_where(CliToken::token_hash.eq(hash)).await?;

    Ok(token.expect("the token").last_used_at)
}

#[laravel::test(app = committing_app)]
async fn following_a_job_needs_no_write_while_another_connection_holds_the_write_lock(
    app: Application,
) -> laravel::Result<()> {
    let database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    let token = cli_token(&app, "bob").await;
    busy(JobKind::Launch, &bob().await?, "bob-kitchen-7", "kitchen").await?;
    let job = Job::first_where(Job::machine.eq("bob-kitchen-7"))
        .await?
        .expect("the job");
    let follow = || {
        app.get(format!("/api/cli/jobs/{}", job.id))
            .token(&token)
            .header("accept", "application/json")
    };
    follow().await.assert_ok();
    let used = last_used(&token).await?.expect("the first request stamps the token");

    app.travel(30.seconds());
    let writer = write_lock(&database).await?;
    for _ in 0..3 {
        follow()
            .await
            .assert_ok()
            .assert_json(json!({ "state": JobState::Running }));
    }
    drop(writer);
    assert_eq!(
        last_used(&token).await?,
        Some(used),
        "a poll within the minute stamps nothing"
    );

    Ok(())
}

#[laravel::test(app = committing_app)]
async fn a_stamp_that_cannot_be_written_does_not_fail_the_request(app: Application) -> laravel::Result<()> {
    let database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    let token = cli_token(&app, "bob").await;
    let follow = || {
        app.get("/api/cli/jobs/0")
            .token(&token)
            .header("accept", "application/json")
    };
    follow().await.assert_not_found();
    let used = last_used(&token).await?.expect("the first request stamps the token");

    app.travel(2.minutes());
    let writer = write_lock(&database).await?;
    follow().await.assert_not_found();
    drop(writer);
    assert_eq!(last_used(&token).await?, Some(used), "the stamp was not written");

    follow().await.assert_not_found();
    assert!(
        last_used(&token).await? > Some(used),
        "the next request stamps the token"
    );

    Ok(())
}

/// The membership answer is a write on a route `sc` polls. With the write lock held it is not
/// noted, the request is served on GitHub's answer, and the next request asks again.
#[laravel::test(app = committing_app)]
async fn a_membership_answer_that_cannot_be_noted_does_not_fail_the_request(app: Application) -> laravel::Result<()> {
    let database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    let token = cli_token(&app, "bob").await;
    let confirmed =
        async || -> laravel::Result<Option<laravel::time::Timestamp>> { Ok(bob().await?.membership_confirmed_at) };
    let at_sign_in = confirmed().await?;
    assert!(at_sign_in.is_some(), "sign-in noted GitHub's answer");

    app.travel(6.minutes());
    let writer = write_lock(&database).await?;
    app.get("/api/cli/jobs/0")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_not_found();
    drop(writer);
    assert_eq!(confirmed().await?, at_sign_in, "nothing was written under the lock");

    app.get("/api/cli/jobs/0")
        .token(&token)
        .header("accept", "application/json")
        .await
        .assert_not_found();
    assert!(
        confirmed().await? > at_sign_in,
        "the next request asked again and noted it"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_link_fills_in_the_code_and_approves_nothing_by_itself(app: Application) {
    let browser = sign_in(&app, "bob").await;
    let started = begin(&app, None).await;
    let code = started["user_code"].as_str().unwrap().to_owned();
    let secret = started["secret"].as_str().unwrap().to_owned();
    let typed_loosely = code.replace('-', "").to_lowercase();

    for (link, shown) in [
        (format!("/cli?code={typed_loosely}"), json!(code)),
        ("/cli?code=not-a-code".to_owned(), Value::Null),
    ] {
        app.get(&link)
            .with_cookies_from(&browser)
            .await
            .assert_ok()
            .assert_inertia()
            .component("Cli/Approve")
            .equals("state", "enter_code")
            .equals("code", shown);
    }
    poll(&app, &secret)
        .await
        .assert_ok()
        .assert_exact_json(json!({ "state": "pending" }));

    approve(&app, &browser, &code)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("state", "approved");
}

#[laravel::test(app = simulated_app)]
async fn a_guest_who_follows_the_link_comes_back_to_the_filled_in_code(app: Application) {
    let started = begin(&app, None).await;
    let code = started["user_code"].as_str().unwrap();
    let link = format!("/cli?code={code}");

    let guest = app.get(&link).await;
    guest.assert_redirect();

    let signed_in = app
        .post("/auth/simulate")
        .with_cookies_from(&guest)
        .form(person("bob"))
        .await;
    signed_in.assert_redirect_to(format!("{KITCHEN}{link}"));

    app.get(&link)
        .with_cookies_from(&signed_in)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("code", json!(code));
}
