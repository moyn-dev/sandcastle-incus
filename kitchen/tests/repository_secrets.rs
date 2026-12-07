mod support;

use std::sync::{Arc, Mutex};

use app::actions::launch::{BoxName, LaunchTarget};
use app::jobs::LaunchBox;
use app::models::{BoxRecord, Job, JobKind, JobLine, JobState, RepositorySecret, User};
use laravel::auth::social::Token;
use laravel::crypt;
use laravel::http::client;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::github_app::{MINT_PATH, a_writer, box_write, granted, installed, minted};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const PAGE: &str = "/moyn-dev/kitchen/secrets";
const VALUE: &str = "sk-live-RepositorySecret-0123456789";
const PAIRING_TOKEN: &str = "ghu_PairingToken1234567890";

const ASKS: &str = r#"
[features]
nesting = "optional"
[secrets.API_KEY]
description = "the key of the test API"
required = true
[secrets.MIRROR_TOKEN]
description = "a token for the mirror"
required = false
"#;

fn kitchen() -> laravel::foundation::ApplicationBuilder {
    app::testing::configure().with_envs([
        ("APP_URL", "https://kitchen.example.dev"),
        ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ("KITCHEN_SC_BIN", "sc"),
        ("KITCHEN_LAUNCH_PROJECT", PROJECT),
    ])
}

fn simulated_app() -> Application {
    kitchen()
        .with_env("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN)
        .create()
}

fn live_app() -> Application {
    kitchen()
        .with_envs([
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
        ])
        .create()
}

/// Signs `login` in through simulated GitHub. `access` is `admin`, `write` or `read` on moyn-dev/kitchen,
/// or anything else for none; issue 7 exists, and `kitchen_setup` is the repository's file.
async fn sign_in(app: &Application, login: &str, access: &str, kitchen_setup: &str) -> TestResponse {
    let mut form = vec![
        ("token", SIMULATE_TOKEN),
        ("login", login),
        ("issues", "moyn-dev/kitchen#7"),
        ("kitchen_setup", kitchen_setup),
    ];
    if ["admin", "write", "read"].contains(&access) {
        form.push((access, "moyn-dev/kitchen"));
    }

    app.post("/auth/simulate").form(form).await
}

async fn set(app: &Application, signed_in: &TestResponse, name: &str, value: &str) -> TestResponse {
    app.post(PAGE)
        .with_cookies_from(signed_in)
        .form([("name", name), ("value", value)])
        .await
}

type Machines = Arc<Mutex<Vec<&'static str>>>;

fn listing(machines: &Machines) -> String {
    let entries: Vec<Value> = machines
        .lock()
        .unwrap()
        .iter()
        .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
        .collect();

    json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
}

/// A Box that goes well, and whose tools print every secret they were handed, as a careless
/// setup script would.
fn box_output() -> String {
    format!(
        "API_KEY is {VALUE}\n== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\nsetup: using {VALUE}\n\
         Thread path: /threads/abc\n== 5. pairing\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\n\
         App link: t3code://pair?token={PAIRING_TOKEN}\n"
    )
}

fn sc(machines: &Machines) -> ProcessFake {
    let listed = machines.clone();
    let created = machines.clone();

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            process::result().output(listing(&listed))
        })
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push(BOX);
            process::result()
        })
        .with("sc connect -q *box.sh secrets*", box_output())
        .with("sc connect *", "")
        .prevent_stray_processes()
}

fn box_stdin(processes: &ProcessFake) -> String {
    processes
        .ran()
        .iter()
        .find(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())
        .unwrap_or_default()
}

fn ran(processes: &ProcessFake, part: &str) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains(part))
        .count()
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

async fn the_job() -> laravel::Result<Job> {
    Ok(Job::query().first().await?.expect("a job"))
}

#[laravel::test(app = simulated_app)]
async fn a_repository_admin_sets_and_removes_a_value_and_never_sees_it_again(app: Application) -> laravel::Result<()> {
    let alice = sign_in(&app, "alice", "admin", ASKS).await;

    app.get(PAGE)
        .with_cookies_from(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .component("RepositorySecrets/Index")
        .equals("repository.label", "moyn-dev/kitchen")
        .equals("file.state", "read")
        .equals("asked.0.name", "API_KEY")
        .equals("asked.0.description", "the key of the test API")
        .equals("asked.0.required", true)
        .equals("asked.0.value", Value::Null)
        .equals("asked.1.name", "MIRROR_TOKEN")
        .equals("asked.1.required", false)
        .etc();

    set(&app, &alice, "API_KEY", VALUE)
        .await
        .assert_redirect_to(PAGE)
        .assert_session_has("status", "API_KEY is set.");
    app.assert_database_has(
        "repository_secrets",
        json!({ "owner": "moyn-dev", "repo": "kitchen", "name": "API_KEY" }),
    )
    .await;
    app.assert_database_missing("repository_secrets", json!({ "value": VALUE }))
        .await;

    let page = app.get(PAGE).with_cookies_from(&alice).await;
    page.assert_ok().assert_dont_see(VALUE);
    page.assert_inertia()
        .equals("asked.0.value.set_by", "alice")
        .equals("asked.1.value", Value::Null)
        .etc();

    set(&app, &alice, "API_KEY", "a-second-value-123")
        .await
        .assert_redirect_to(PAGE);
    let secrets = RepositorySecret::query().get().await?;
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].value.as_str(), "a-second-value-123");

    app.delete(format!("{PAGE}/API_KEY"))
        .with_cookies_from(&alice)
        .await
        .assert_redirect_to(PAGE)
        .assert_session_has("status", "API_KEY has no value now.");
    app.assert_database_count("repository_secrets", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn only_an_admin_of_the_repository_reads_or_changes_its_secrets(app: Application) -> laravel::Result<()> {
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);

    let bob = sign_in(&app, "bob", "read", ASKS).await;
    app.get(PAGE).with_cookies_from(&bob).await.assert_forbidden();
    set(&app, &bob, "API_KEY", "bobs-own-value-123")
        .await
        .assert_forbidden();
    app.delete(format!("{PAGE}/API_KEY"))
        .with_cookies_from(&bob)
        .await
        .assert_forbidden();

    let carol = sign_in(&app, "carol", "none", ASKS).await;
    app.get(PAGE).with_cookies_from(&carol).await.assert_not_found();
    set(&app, &carol, "API_KEY", "carols-own-value-1")
        .await
        .assert_not_found();
    app.delete(format!("{PAGE}/API_KEY"))
        .with_cookies_from(&carol)
        .await
        .assert_not_found();

    // Another organization's repository is not the Kitchen's, admin or not.
    app.get("/elsewhere/kitchen/secrets")
        .with_cookies_from(&alice)
        .await
        .assert_not_found();

    app.get(PAGE).await.assert_redirect_to("/");

    let secrets = RepositorySecret::query().get().await?;
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].value.as_str(), VALUE);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_refused_value_does_not_come_back_as_old_input(app: Application) {
    let alice = sign_in(&app, "alice", "admin", ASKS).await;

    set(&app, &alice, "GH_TOKEN", VALUE)
        .await
        .assert_invalid(&["name"])
        .assert_session_missing_input("value");
    set(&app, &alice, "lower case", VALUE)
        .await
        .assert_invalid(&["name"])
        .assert_session_missing_input("value");
    app.assert_database_count("repository_secrets", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_set_value_reaches_the_box_and_no_log_line_page_or_response(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines);
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);

    let bob = sign_in(&app, "bob", "write", ASKS).await;
    let launched = app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    launched.assert_dont_see(VALUE);
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);

    let stdin = box_stdin(&processes);
    assert!(stdin.contains(&format!("API_KEY={VALUE}\n")), "{stdin}");
    assert!(!stdin.lines().any(|line| line.starts_with("MIRROR_TOKEN=")), "{stdin}");

    let log = stored_log().await?;
    assert!(!log.contains(VALUE), "{log}");
    assert!(log.contains("secret API_KEY: set"), "{log}");
    assert!(
        log.contains("secret MIRROR_TOKEN: optional, and it has no value, so the Box goes without it"),
        "{log}"
    );
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_dont_see(VALUE);

    Ok(())
}

/// #296: a Launch needs read access only, and a repository's secrets are for those who can write
/// to it.
#[laravel::test(app = simulated_app)]
async fn a_reader_launches_a_working_box_without_the_repositorys_secrets(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines);
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);
    set(&app, &alice, "MIRROR_TOKEN", "mirror-value-0123456789")
        .await
        .assert_redirect_to(PAGE);

    let bob = sign_in(&app, "bob", "read", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);

    let stdin = box_stdin(&processes);
    assert!(stdin.lines().any(|line| line.starts_with("GH_TOKEN=")), "{stdin}");
    assert!(!stdin.contains("API_KEY="), "{stdin}");
    assert!(!stdin.contains("MIRROR_TOKEN="), "{stdin}");
    assert!(!stdin.contains(VALUE), "{stdin}");
    assert!(!stdin.contains("mirror-value-0123456789"), "{stdin}");

    let log = stored_log().await?;
    assert!(
        log.contains(
            "secrets API_KEY, MIRROR_TOKEN: not handed to the Box. That takes write access to moyn-dev/kitchen, \
             which the launcher does not have."
        ),
        "{log}"
    );
    assert!(!log.contains("secret API_KEY: set"), "{log}");
    // The Box's tools print the value all the same, from a file an earlier Launch wrote. Every
    // reader sees the job's page.
    assert!(log.contains("setup: using [redacted]"), "{log}");
    assert!(!log.contains(VALUE), "{log}");
    app.assert_database_count("given_secrets", 0).await;

    Ok(())
}

/// #296: the launcher could write when the Box was first launched and reads now, and the value
/// was replaced since. The Box still prints the value it was given, and the log does not show it.
#[laravel::test(app = simulated_app)]
async fn a_relaunch_by_a_reader_logs_no_value_the_box_was_given_before(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let _processes = sc(&machines);
    let alice = sign_in(&app, "alice", "admin", ASKS).await;
    set(&app, &alice, "API_KEY", VALUE).await.assert_redirect_to(PAGE);
    let bob = sign_in(&app, "bob", "write", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    app.assert_database_count("given_secrets", 1).await;

    set(&app, &alice, "API_KEY", "a-second-value-123")
        .await
        .assert_redirect_to(PAGE);
    let bob = sign_in(&app, "bob", "read", ASKS).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;

    let jobs = Job::query().get().await?;
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|job| job.state == JobState::Done), "{jobs:?}");
    let log = stored_log().await?;
    assert_eq!(log.matches("setup: using [redacted]").count(), 2, "{log}");
    assert!(!log.contains(VALUE), "{log}");

    Ok(())
}

/// A GitHub error is never an allow: the Box is launched, without the values.
#[laravel::test(app = live_app)]
async fn a_launch_that_github_does_not_answer_hands_over_no_repository_secret(app: Application) -> laravel::Result<()> {
    // GitHub answers the Launch's first question, which the Box's token needs, and not the
    // second, which the repository's secrets need.
    let _http = github_answering(
        client::sequence().push(a_writer()).push(500),
        &fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"),
    );
    let machines = Machines::default();
    let processes = sc(&machines);
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &"moyn-dev/Kitchen".parse()?,
        &app::actions::launch::SecretName::parse("GIT_MOYN_TOKEN")?,
        VALUE,
        &admin,
    )
    .await?;

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let stdin = box_stdin(&processes);
    assert!(stdin.lines().any(|line| line.starts_with("GH_TOKEN=")), "{stdin}");
    assert!(!stdin.contains("GIT_MOYN_TOKEN="), "{stdin}");
    assert!(!stdin.contains(VALUE), "{stdin}");
    let log = stored_log().await?;
    assert!(
        log.contains(
            "secret GIT_MOYN_TOKEN: not handed to the Box. GitHub did not say whether the launcher can write to \
             moyn-dev/kitchen."
        ),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_required_secret_without_a_value_stops_the_launch_before_sandcastle(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    let bob = sign_in(&app, "bob", "read", ASKS).await;

    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;

    processes.assert_nothing_ran();
    let job = the_job().await?;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            "moyn-dev/kitchen needs the secret API_KEY, which has no value. An admin of the repository sets it at \
             https://kitchen.example.dev/moyn-dev/kitchen/secrets. Nothing was created or changed."
        )
    );
    assert!(
        stored_log()
            .await?
            .contains("secret API_KEY: required, and it has no value")
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_repository_may_not_ask_for_the_kitchens_own_names(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    for name in [
        "GH_TOKEN",
        "GH_REFRESH_TOKEN",
        "PROXY_API_KEY",
        "OP_SERVICE_ACCOUNT_TOKEN",
    ] {
        let asks = format!("[secrets.{name}]\ndescription = \"mine\"\nrequired = false\n");
        let alice = sign_in(&app, "alice", "admin", &asks).await;

        app.get(PAGE)
            .with_cookies_from(&alice)
            .await
            .assert_ok()
            .assert_inertia()
            .equals("file.state", "invalid")
            .equals(
                "file.reason",
                format!("[secrets] {name} is the Kitchen's own; a repository may not ask for it"),
            )
            .equals("asked", json!([]))
            .etc();
        set(&app, &alice, name, VALUE).await.assert_invalid(&["name"]);

        app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&alice).await;
        let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
        assert_eq!(job.state, JobState::Failed);
        assert!(
            job.failure
                .as_deref()
                .is_some_and(|failure| failure.contains(&format!("{name} is the Kitchen's own"))),
            "{:?}",
            job.failure
        );
    }
    processes.assert_nothing_ran();
    app.assert_database_count("repository_secrets", 0).await;

    Ok(())
}

/// A Box's record and its queued launch, as `POST` on the launch page leaves them.
async fn recorded_launch() -> laravel::Result<Job> {
    let user = User::factory().create().await?;
    let target = LaunchTarget::issue("moyn-dev/kitchen".parse()?, 7);
    let name = BoxName::of("bob", &target)?;
    create!(BoxRecord {
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
    })
    .await?;

    create!(Job {
        kind: JobKind::Launch,
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await
}

fn github_token() -> laravel::Result<String> {
    crypt::encrypt(Token {
        access: "ghu_LauncherToken1234567890".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    })
}

/// GitHub for a launcher who can push to `moyn-dev/kitchen`.
fn github_with(kitchen_setup: &str) -> client::HttpFake {
    github_answering(a_writer(), kitchen_setup)
}

/// GitHub, with `repository` as its answer about `moyn-dev/kitchen`. A Launch asks that twice:
/// for the Box's token, then for the repository's secrets.
fn github_answering(repository: impl Into<client::FakeHandler>, kitchen_setup: &str) -> client::HttpFake {
    client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", repository)
        .with(MINT_PATH, minted(box_write()))
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            client::response().body(kitchen_setup.to_owned()),
        )
        .prevent_stray_requests()
}

async fn launch(app: &Application) -> laravel::Result<Job> {
    installed(granted()).await?;
    let job = recorded_launch().await?;
    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
    })
    .await
    .assert_succeeded();

    Job::find_or_fail(job.id).await
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/{name}", env!("CARGO_MANIFEST_DIR"))).expect("the fixture")
}

#[laravel::test(app = live_app)]
async fn this_repositorys_own_kitchen_setup_toml_launches_unchanged(app: Application) -> laravel::Result<()> {
    let _http = github_with(&fixture("../kitchen-setup.toml"));
    let machines = Machines::default();
    let processes = sc(&machines);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert_eq!(ran(&processes, "sc create "), 1);
    assert_eq!(
        ran(
            &processes,
            &format!("sc create {PROJECT}/{BOX} --image kitchen-box-latest --nesting --kvm --vsock")
        ),
        1
    );
    let log = stored_log().await?;
    for name in [
        "TAILSCALE_AUTH_KEY",
        "SANDCASTLE_E2E_CLOUDFLARE_TOKEN",
        "SANDCASTLE_E2E_PUBLIC_DNS_ZONE",
    ] {
        assert!(
            log.contains(&format!(
                "secret {name}: optional, and it has no value, so the Box goes without it"
            )),
            "{log}"
        );
    }

    Ok(())
}

#[laravel::test(app = live_app)]
async fn kitchen_setups_demo_launches_once_its_secret_has_a_value(app: Application) -> laravel::Result<()> {
    let _http = github_with(&fixture("tests/fixtures/kitchen-setup/kitchen-setup-demo.toml"));
    let machines = Machines::default();
    let processes = sc(&machines);
    let admin = User::factory().create().await?;
    app::actions::repository_secrets::set(
        &"moyn-dev/Kitchen".parse()?,
        &app::actions::launch::SecretName::parse("GIT_MOYN_TOKEN")?,
        VALUE,
        &admin,
    )
    .await?;

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert!(box_stdin(&processes).contains(&format!("GIT_MOYN_TOKEN={VALUE}\n")));
    assert!(!stored_log().await?.contains(VALUE));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_kitchen_setup_toml_with_keys_that_are_gone_is_refused_with_the_hint(
    app: Application,
) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    for (file, hint) in [
        (
            "[setup]\nrun = \"scripts/setup.sh\"\n",
            "[setup] run is gone: the box runs the repo's mise task setup after mise install, so name the script there",
        ),
        (
            "[env]\nfile = \".env.e2e\"\n",
            "[env] is gone: the box keeps the secrets in ~/.kitchen-setup/env, outside the clone; read them from there",
        ),
        (
            "[network]\n",
            "kitchen-setup.toml has network; it knows only features, setup, secrets",
        ),
    ] {
        let _http = github_with(file);
        let job = launch(&app).await?;

        assert_eq!(job.state, JobState::Failed);
        assert!(
            job.failure.as_deref().is_some_and(|failure| failure.contains(hint)),
            "{:?}",
            job.failure
        );
        Job::query().delete().await?;
        BoxRecord::query().delete().await?;
    }
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_value_is_kept_as_typed_and_must_be_one_the_log_can_hide(app: Application) -> laravel::Result<()> {
    let long_name = "A_VERY_LONG_NAME_THAT_IS_LONGER_THAN_SIXTY_FOUR_CHARACTERS_FOR_SURE_1234";
    let alice = sign_in(&app, "alice", "admin", ASKS).await;

    // The job log leaves lines under 8 characters alone, so such a value could show there.
    for short in ["hunter2", "a-long-first-line\nshort\n"] {
        set(&app, &alice, "API_KEY", short)
            .await
            .assert_invalid(&["value"])
            .assert_session_missing_input("value");
    }
    app.assert_database_count("repository_secrets", 0).await;

    let typed = "  padded-value-1234\nsecond-line-5678\n";
    set(&app, &alice, "API_KEY", typed).await.assert_redirect_to(PAGE);
    set(&app, &alice, long_name, VALUE).await.assert_redirect_to(PAGE);
    let api_key = RepositorySecret::query()
        .filter(RepositorySecret::name.eq("API_KEY"))
        .first()
        .await?
        .expect("API_KEY is set");
    assert_eq!(api_key.value.as_str(), typed);
    app.assert_database_has("repository_secrets", json!({ "name": long_name }))
        .await;

    Ok(())
}
