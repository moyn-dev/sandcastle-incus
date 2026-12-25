mod support;

use std::sync::{Arc, Mutex};

use app::actions::github::{RepositoryAccess, SimulatedPerson};
use app::actions::jobs::{self, End};
use app::actions::launch::{self, BoxName, FirstThread, LaunchTarget, Which, box_name};
use app::actions::redact::Redactor;
use app::actions::workstations::LinkChoice;
use app::actions::{given_secrets, jot};
use app::jobs::LaunchBox;
use app::models::{
    BoxRecord, Job, JobKind, JobLine, JobPhase, JobState, LaunchResult, PhaseOutcome, SecretHash, User, Workstation,
};
use laravel::auth::social::Token;
use laravel::http::client;
use laravel::model::{create, update};
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::{crypt, queue};
use serde_json::{Value, json};
use support::cli::{Person, deleted_archive, sign_in, user};
use support::github_app::*;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const PAIRING_TOKEN: &str = "ghu_PairingToken1234567890";
const UNREADABLE: &str = "The Kitchen cannot decrypt a value this launch needs: one the launch log must hide for this Box or \
                          its repository, or a secret of the Kitchen's GitHub App. That is what a changed APP_KEY leaves \
                          behind: an operator must put the key the value was written with into APP_PREVIOUS_KEYS. No \
                          Machine was created or changed.";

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
            ("KITCHEN_PROXY_URL", "https://proxy.example.dev"),
            ("KITCHEN_PROXY_API_KEY", "proxy-key-12345678"),
            ("KITCHEN_GHCR_PULL_USER", "moyn-pull"),
            ("KITCHEN_GHCR_PULL_TOKEN", "ghp_pull-token-12345678"),
        ])
        .create()
}

async fn sign_in_as_bob(app: &Application) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("read", "moyn-dev/kitchen"),
            ("issues", "moyn-dev/kitchen#7"),
            ("pulls", "moyn-dev/kitchen#8"),
        ])
        .await
}

/// The Machines `sc ls` lists, shared with the fake `sc create`.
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

/// What a Box prints over one connection when a Launch goes well.
fn box_output() -> String {
    format!(
        "-- packages: apt\n   already 0s\n== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\n\
         Thread path: /threads/abc\n== 5. pairing\nPairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\n\
         App link: t3code://pair?token={PAIRING_TOKEN}\n"
    )
}

/// A fake `sc` for the Launch Project: `create` adds the Machine, and the Box answers `on_box`
/// to the connection that sets it up.
fn sc(machines: &Machines, on_box: impl Into<process::FakeHandler>) -> ProcessFake {
    sc_for(BOX, machines, on_box)
}

fn sc_for(machine: &'static str, machines: &Machines, on_box: impl Into<process::FakeHandler>) -> ProcessFake {
    let listed = machines.clone();
    let created = machines.clone();

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            process::result().output(listing(&listed))
        })
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push(machine);
            process::result().output("Machine created.\n")
        })
        .with(format!("sc connect -q {PROJECT}/{machine} -- true").as_str(), "")
        .with("sc connect -q * tar -x -C *", "")
        .with("sc connect -q *box.sh secrets*", on_box)
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes()
}

/// The commands that ran and hold `part`, in order.
fn ran(processes: &ProcessFake, part: &str) -> Vec<String> {
    processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .filter(|command| command.contains(part))
        .collect()
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

async fn phase(number: u32) -> laravel::Result<JobPhase> {
    Ok(JobPhase::query()
        .filter(JobPhase::number.eq(number))
        .order_by(JobPhase::id.desc())
        .first()
        .await?
        .unwrap_or_else(|| panic!("phase {number} was not logged")))
}

fn enterprise_app() -> Application {
    kitchen()
        .with_env("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN)
        .with_env("GITHUB_URL", "https://GHE.example.com:8443/")
        .create()
}

#[laravel::test(app = simulated_app)]
async fn only_a_launch_asked_to_update_t3_lets_the_box_restart_it(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    for (form, updates) in [
        (vec![], 0),
        (vec![("update_t3", "true")], 1),
        (vec![("update_t3", "false")], 0),
    ] {
        // A Launch takes the session's GitHub token with it.
        let signed_in = sign_in_as_bob(&app).await;
        let processes = sc(&machines, box_output());
        app.post("/moyn-dev/kitchen/issues/7")
            .form(form)
            .with_cookies_from(&signed_in)
            .await
            .assert_redirect();
        assert_eq!(ran(&processes, "box.sh secrets").len(), 1);
        assert_eq!(ran(&processes, "KITCHEN_UPDATE_T3=1 bash").len(), updates);
    }

    Ok(())
}

#[laravel::test(app = enterprise_app)]
async fn a_box_is_told_the_host_of_a_github_that_is_not_github_com(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    processes.assert_ran_where(|process| {
        let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        process.command().contains("box.sh secrets") && stdin.contains("\nGH_HOST=ghe.example.com\n")
    });

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_is_told_to_use_the_git_cache_unless_the_operator_turned_it_off(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    processes.assert_ran_where(|process| {
        let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        process.command().contains("box.sh secrets") && stdin.lines().any(|line| line == "KITCHEN_GIT_CACHE=1")
    });

    Ok(())
}

fn no_git_cache_app() -> Application {
    kitchen()
        .with_env("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN)
        .with_env("KITCHEN_GIT_CACHE", "false")
        .create()
}

#[laravel::test(app = no_git_cache_app)]
async fn a_kitchen_deployed_without_the_git_cache_tells_its_boxes_so(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    processes.assert_ran_where(|process| {
        let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        process.command().contains("box.sh secrets") && stdin.lines().any(|line| line == "KITCHEN_GIT_CACHE=0")
    });

    Ok(())
}

/// The Kitchen's service user has no Auth App login, so `sc connect` could never take the cache
/// path, and each try wrote a `sc: slow connect` line into the launch log.
#[laravel::test(app = simulated_app)]
async fn every_sc_command_of_a_launch_runs_without_the_connect_cache(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    let ran = processes.ran();
    assert!(ran.iter().any(|process| process.command().contains("box.sh secrets")));
    for process in ran.iter() {
        assert_eq!(
            process.env("SANDCASTLE_CONNECT_CACHE").and_then(|value| value.to_str()),
            Some("0"),
            "{}",
            process.command()
        );
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_member_with_read_access_launches_a_box_and_gets_a_pairing_link(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;
    let bob_id = SimulatedPerson {
        login: "bob".to_owned(),
        ..SimulatedPerson::default()
    }
    .id();

    app.get("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Launch/Show")
        .equals("target.label", "moyn-dev/kitchen#7")
        .equals("branch", "issues/7")
        .equals("refusal", Value::Null)
        .equals("box", Value::Null)
        .etc();
    processes.assert_nothing_ran();

    let launched = app
        .post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;
    let job = Job::query().first().await?.expect("a job");
    launched.assert_redirect_to(format!("/jobs/{}", job.id));

    assert_eq!(
        processes
            .ran()
            .iter()
            .take(3)
            .map(Invocation::command)
            .collect::<Vec<_>>(),
        [
            format!("sc ls --json {PROJECT}"),
            format!("sc create {PROJECT}/{BOX} --image kitchen-box-latest --port 3773 --nesting --kvm"),
            format!("sc connect -q {PROJECT}/{BOX} -- true"),
        ]
    );
    processes
        .assert_ran_where(|process| {
            let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
            process.command().contains("box.sh moyn-dev/kitchen issues 7 - 3773")
                && stdin.contains("GH_TOKEN=ghs_")
                && stdin.contains("GH_RENEWAL_URL=https://kitchen.example.dev/api/github-token\n")
                && stdin.contains("GH_RENEWAL_SECRET=kitchen_box_")
                && stdin.contains("GH_TOKEN_EXPIRES_AT=")
                && stdin.contains("GH_GIT_NAME=bob\n")
                && stdin.contains(&format!("GH_GIT_EMAIL={bob_id}+bob@users.noreply.github.com\n"))
                && !stdin.contains("simulated")
                && !stdin.contains("GH_REFRESH")
                && !stdin.contains("PROXY_API_KEY")
                && !stdin.contains("GHCR_PULL_")
                && !stdin.contains("GH_HOST")
                && !stdin.contains("KITCHEN_JOT_TOKEN")
        })
        .assert_ran_where(|process| {
            process.command().contains("tar -x -C") && process.input().is_some_and(|tar| tar.len() > 10_000)
        });

    assert_eq!(job.state, JobState::Done);
    assert_eq!(job.exit, Some(0));
    assert_eq!(phase(1).await?.outcome, Some(PhaseOutcome::Done));
    assert_eq!(phase(4).await?.outcome, Some(PhaseOutcome::Done));
    assert_eq!(phase(5).await?.outcome, Some(PhaseOutcome::Done));
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box is recorded");
    assert_eq!(record.last_launch, Some(LaunchResult::Done));
    assert_eq!(record.title.as_deref(), Some("Simulated issue 7"));
    assert!(record.paired_at.is_some());

    let log = stored_log().await?;
    assert!(log.contains("-- repo: clone moyn-dev/kitchen"), "{log}");
    assert!(!log.contains(PAIRING_TOKEN) && !log.contains("simulated:"), "{log}");

    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Jobs/Show")
        .equals("job.state", "done")
        .equals("job.login", "bob")
        .equals(
            "links.pairing_url",
            format!("http://10.0.0.5:3773/pair#token={PAIRING_TOKEN}"),
        )
        .equals("links.thread_url", "http://10.0.0.5:3773/threads/abc")
        .equals("links.app_link", format!("t3code://pair?token={PAIRING_TOKEN}"))
        .equals("links.minutes_left", 15)
        .has_count("phases", 5)
        .etc();

    app.get("/")
        .with_cookies_from(&launched)
        .await
        .assert_inertia()
        .component("Dashboard")
        .has_count("boxes", 1)
        .equals("boxes.0.machine", BOX)
        .equals("boxes.0.state", "running")
        .equals("boxes.0.job.state", "done")
        .equals("boxes.0.target.path", "/moyn-dev/kitchen/issues/7")
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_pairing_link_is_for_the_launcher_and_only_while_it_is_valid(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let _processes = sc(&machines, box_output());
    let bob = sign_in_as_bob(&app).await;
    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;
    let job = Job::query().first().await?.expect("a job");

    let carol = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "carol"),
            ("read", "moyn-dev/kitchen"),
        ])
        .await;
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&carol)
        .await
        .assert_ok()
        .assert_dont_see(PAIRING_TOKEN)
        .assert_inertia()
        .equals("job.state", "done")
        .equals("links", Value::Null)
        .etc();

    let dave = app
        .post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", "dave")])
        .await;
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&dave)
        .await
        .assert_not_found();

    app.travel(16.minutes());
    let bob = sign_in_as_bob(&app).await;
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_dont_see(PAIRING_TOKEN)
        .assert_inertia()
        .equals("links", Value::Null)
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_launch_hands_its_github_token_to_the_box_and_keeps_none(app: Application) {
    let machines = Machines::default();
    let _processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;

    let launched = app
        .post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;
    launched.assert_session_missing("github_token");
    app.assert_database_count("failed_jobs", 0).await;

    app.get("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&launched)
        .await
        .assert_redirect_to("/")
        .assert_session_has("status", "Sign in again to continue.");
}

#[laravel::test(app = simulated_app)]
async fn a_repository_the_person_cannot_read_is_not_found(app: Application) {
    let processes = process::fake().prevent_stray_processes();
    let signed_in = sign_in_as_bob(&app).await;

    for path in ["/moyn-dev/secret/issues/1", "/other-org/kitchen/issues/7"] {
        app.get(path).with_cookies_from(&signed_in).await.assert_not_found();
        app.post(path).with_cookies_from(&signed_in).await.assert_not_found();
    }

    processes.assert_nothing_ran();
    app.assert_database_count("boxes", 0).await;
    app.assert_database_count("box_jobs", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_guest_is_sent_to_sign_in(app: Application) {
    app.get("/moyn-dev/kitchen/issues/7").await.assert_redirect_to("/");
    app.post("/moyn-dev/kitchen/issues/7").await.assert_redirect_to("/");
    app.get("/jobs/1").await.assert_redirect_to("/");
}

#[laravel::test(app = simulated_app)]
async fn an_issue_that_does_not_exist_creates_no_machine(app: Application) {
    let processes = process::fake().prevent_stray_processes();
    let signed_in = sign_in_as_bob(&app).await;

    app.get("/moyn-dev/kitchen/issues/99")
        .with_cookies_from(&signed_in)
        .await
        .assert_not_found()
        .assert_inertia()
        .component("Launch/Show")
        .equals("refusal", "moyn-dev/kitchen#99 does not exist on GitHub.")
        .etc();
    app.post("/moyn-dev/kitchen/issues/99")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/moyn-dev/kitchen/issues/99")
        .assert_session_has("status", "moyn-dev/kitchen#99 does not exist on GitHub.");

    processes.assert_nothing_ran();
    app.assert_database_count("boxes", 0).await;
    app.assert_database_count("box_jobs", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_box_name_that_does_not_fit_is_refused_before_anything_is_created(app: Application) {
    let processes = process::fake().prevent_stray_processes();
    let repo = "a-repository-name-that-is-much-too-long-for-one-dns-label-of-a-box";
    let signed_in = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("read", &format!("moyn-dev/{repo}")),
            ("issues", &format!("moyn-dev/{repo}#7")),
        ])
        .await;

    app.post(format!("/moyn-dev/{repo}/issues/7"))
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to(format!("/moyn-dev/{repo}/issues/7"))
        .assert_session_where("status", |status: String| status.contains("holds at most 63"));

    processes.assert_nothing_ran();
    app.assert_database_count("boxes", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_second_launch_of_the_same_issue_reuses_the_box(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines, box_output());

    for _ in 0..2 {
        let signed_in = sign_in_as_bob(&app).await;
        app.post("/moyn-dev/kitchen/issues/7")
            .with_cookies_from(&signed_in)
            .await
            .assert_redirect();
    }

    assert_eq!(ran(&processes, "sc create ").len(), 1);
    assert_eq!(ran(&processes, "box.sh secrets").len(), 2);
    app.assert_database_count("boxes", 1).await;
    app.assert_database_count("box_jobs", 2).await;
    let second = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
    assert_eq!(second.state, JobState::Done);
    let machine = JobPhase::query()
        .filter(JobPhase::job_id.eq(second.id) & JobPhase::number.eq(1_u32))
        .first()
        .await?
        .expect("the machine phase");
    assert_eq!(machine.outcome, Some(PhaseOutcome::Already));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn two_launches_of_one_box_cannot_run_at_once(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    let queue = queue::fake();

    let first = sign_in_as_bob(&app).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&first)
        .await
        .assert_redirect();
    let job = Job::query().first().await?.expect("a job");
    assert_eq!(job.state, JobState::Queued);

    let second = sign_in_as_bob(&app).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&second)
        .await
        .assert_redirect_to(format!("/jobs/{}", job.id))
        .assert_session_has("status", "bob-kitchen-7 has an unfinished launch already. This is it.")
        // Its token was not handed to a Box, so it stays.
        .assert_session_where("github_token", |held: String| !held.is_empty());

    queue.assert_pushed_times::<LaunchBox>(1);
    // The queue's table is at rest: the token in the payload is not readable there.
    queue.assert_pushed_where::<LaunchBox>(|pushed| {
        !pushed.token.contains("simulated") && crypt::decrypt::<Token>(&pushed.token).is_ok()
    });
    app.assert_database_count("box_jobs", 1).await;
    processes.assert_nothing_ran();

    app.get("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&second)
        .await
        .assert_inertia()
        .equals("box.machine", BOX)
        .equals("box.job.state", "queued")
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_database_refuses_a_second_unfinished_job_for_a_box(_app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let unfinished = |state: JobState| {
        create!(Job {
            kind: JobKind::Delete,
            machine: BOX,
            user_id: user.id,
            owner: "moyn-dev",
            repo: "kitchen",
            state: state,
        })
    };

    unfinished(JobState::Running).await?;
    let error = unfinished(JobState::Queued)
        .await
        .expect_err("one unfinished job per Box");
    assert!(laravel::db::is_unique_violation(&error), "{error}");
    unfinished(JobState::Failed).await?;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_phase_that_fails_shows_as_failed_and_no_secret_reaches_the_log(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    // A tool on the Box echoes its environment, token included, and then fails.
    let _processes = sc(&machines, |process: &Invocation| {
        let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        process::result()
            .output(format!(
                "== 4. box\n-- github: gh and git\n{stdin}gh: Bad credentials (HTTP 401)\n"
            ))
            .exit_code(1)
    });
    let signed_in = sign_in_as_bob(&app).await;
    let simulated: String = SimulatedPerson {
        login: "bob".to_owned(),
        member: true,
        ..SimulatedPerson::default()
    }
    .token()?
    .access;
    let token_start = &simulated[..simulated.find("bob").unwrap()];

    let launched = app
        .post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    let job = Job::query().first().await?.expect("a job");
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.exit, Some(1));
    assert_eq!(
        job.failure.as_deref(),
        Some("The launch failed in phase 4. box (exit 1). Launching again repairs the Box.")
    );
    assert_eq!(phase(3).await?.outcome, Some(PhaseOutcome::Done));
    assert_eq!(phase(4).await?.outcome, Some(PhaseOutcome::Failed));

    let log = stored_log().await?;
    assert!(log.contains("gh: Bad credentials (HTTP 401)"), "{log}");
    assert!(log.contains("GH_TOKEN=[redacted]"), "{log}");
    assert!(log.contains("GH_RENEWAL_SECRET=[redacted]"), "{log}");
    assert!(!log.contains("ghs_") && !log.contains("kitchen_box_"), "{log}");
    assert!(
        !log.contains(token_start) && !log.contains("simulated_refresh_token"),
        "{log}"
    );

    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_ok()
        .assert_dont_see(token_start)
        .assert_inertia()
        .equals("job.state", "failed")
        .equals("links", Value::Null)
        .equals("phases.3.outcome", "failed")
        .etc();
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    assert_eq!(record.last_launch, Some(LaunchResult::Failed));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_pairing_that_fails_leaves_none_of_its_output_in_the_log(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let _processes = sc(
        &machines,
        process::result()
            .output(format!(
                "== 4. box\n== 5. pairing\nPairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\n\
                 token {PAIRING_TOKEN}\n!! t3 pair failed (exit 3)\n"
            ))
            .error_output(format!("sc: {PAIRING_TOKEN}\n"))
            .exit_code(3),
    );
    let signed_in = sign_in_as_bob(&app).await;

    let launched = app
        .post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    let job = Job::query().first().await?.expect("a job");
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(phase(5).await?.outcome, Some(PhaseOutcome::Failed));
    let log = stored_log().await?;
    assert!(log.contains("!! t3 pair failed (exit 3)"), "{log}");
    assert!(!log.contains("ghu_") && !log.contains("Pairing URL"), "{log}");
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&launched)
        .await
        .assert_dont_see(PAIRING_TOKEN);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launch_that_exits_0_without_links_is_failed(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let _processes = sc(&machines, "== 4. box\n== 5. pairing\nT3 printed something else\n");
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    let job = Job::query().first().await?.expect("a job");
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.failure.as_deref(), Some("The Box gave no pairing link."));
    assert!(!stored_log().await?.contains("T3 printed something else"));

    Ok(())
}

/// A Box's record and its launch job, as `POST` on the launch page leaves them.
async fn recorded_launch(state: JobState) -> laravel::Result<Job> {
    installed(granted()).await?;
    let user = User::factory().create().await?;
    let target = LaunchTarget::issue("moyn-dev/kitchen".parse()?, 7);
    let name = box_name("bob", &target)?;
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
        state: state,
    })
    .await
}

fn github_token() -> laravel::Result<String> {
    crypt::encrypt(Token {
        access: "ghu_LauncherToken1234567890".to_owned(),
        refresh: Some("ghr_LauncherRefresh1234567890".to_owned()),
        expires_at: Some(laravel::time::Timestamp::from_second(4_000_000_000)?),
        scopes: Vec::new(),
    })
}

#[laravel::test(app = simulated_app)]
async fn a_launch_that_was_interrupted_converges_when_it_runs_again(app: Application) -> laravel::Result<()> {
    // The first attempt created the Machine and was killed with its worker.
    let machines = Machines::new(Mutex::new(vec![BOX]));
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Running).await?;
    let token = crypt::encrypt(
        SimulatedPerson {
            login: "bob".to_owned(),
            member: true,
            repositories: [("moyn-dev/kitchen".parse()?, RepositoryAccess::Read)].into(),
            ..SimulatedPerson::default()
        }
        .token()?,
    )?;

    // The queue delivers the job as it was dispatched: queued.
    let dispatched = Job {
        state: JobState::Queued,
        ..job.clone()
    };
    app.job(LaunchBox {
        job: dispatched.clone(),
        token: token.clone(),
        thread: None,
        update_t3: None,
    })
    .attempt(2)
    .await
    .assert_succeeded();

    assert_eq!(ran(&processes, "sc create "), Vec::<String>::new());
    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Done);
    assert!(
        stored_log()
            .await?
            .contains("The Kitchen was interrupted during this launch.")
    );
    app.assert_database_count("boxes", 1).await;

    // A third delivery of a job that has ended does nothing.
    app.job(LaunchBox {
        job: dispatched,
        token,
        thread: None,
        update_t3: None,
    })
    .attempt(3)
    .await
    .assert_succeeded();
    assert_eq!(ran(&processes, "box.sh secrets").len(), 1);

    Ok(())
}

fn github_with(kitchen_setup: impl Into<client::FakeHandler>) -> client::HttpFake {
    client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            kitchen_setup,
        )
        .prevent_stray_requests()
}

#[laravel::test(app = live_app)]
async fn what_the_repository_requires_decides_how_the_machine_is_created(app: Application) -> laravel::Result<()> {
    let http = github_with(client::response().body(
        "[features]\nnesting = \"required\"\nkvm = \"optional\"\n[secrets.API_KEY]\ndescription = \"x\"\nrequired = false\n",
    ));
    let machines = Machines::default();
    let created = machines.clone();
    // This host has no /dev/kvm: a create that asks for it fails and leaves nothing behind.
    let processes = process::fake()
        .with(
            "sc create * --kvm *",
            process::result()
                .error_output("The required device path doesn't exist\n")
                .exit_code(1),
        )
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push(BOX);
            process::result()
        })
        .with("sc ls --json *", {
            let listed = machines.clone();
            move |_: &Invocation| process::result().output(listing(&listed))
        })
        .with("sc connect -q *box.sh secrets*", box_output())
        .with("sc connect *", "")
        .prevent_stray_processes();
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(
        ran(&processes, "sc create "),
        [
            format!("sc create {PROJECT}/{BOX} --image kitchen-box-latest --port 3773 --nesting --kvm --vsock"),
            format!("sc create {PROJECT}/{BOX} --image kitchen-box-latest --port 3773 --nesting --vsock"),
        ]
    );
    processes.assert_ran_where(|process| {
        let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        process
            .command()
            .contains("box.sh moyn-dev/kitchen issues 7 https://proxy.example.dev 3773")
            && stdin.contains(&format!("GH_TOKEN={BOX_TOKEN}\n"))
            && stdin.contains("PROXY_API_KEY=proxy-key-12345678\n")
            && stdin.contains("GHCR_PULL_USER=moyn-pull\n")
            && stdin.contains("GHCR_PULL_TOKEN=ghp_pull-token-12345678\n")
            && stdin.contains("GH_TOKEN_EXPIRES_AT=4070908800\n")
            && !stdin.contains("ghu_")
            && !stdin.contains("ghr_")
    });
    http.assert_sent(|request| {
        request.url().ends_with("/contents/kitchen-setup.toml")
            && request.has_header("authorization", "Bearer ghu_LauncherToken1234567890")
    });
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    let log = stored_log().await?;
    assert!(log.contains("The required device path doesn't exist"), "{log}");
    assert!(log.contains("kitchen-setup.toml: from the default branch"), "{log}");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_required_feature_the_host_lacks_stops_the_launch(app: Application) -> laravel::Result<()> {
    let _http = github_with(client::response().body("[features]\nkvm = \"required\"\n"));
    let processes = process::fake()
        .with("sc ls --json *", r#"{"listings":[{"entries":[]}]}"#)
        .with("sc create *", process::result().exit_code(1))
        .prevent_stray_processes();
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    // Nesting is only wanted, so the second try drops it; the required /dev/kvm stays in both.
    assert_eq!(
        ran(&processes, "sc create "),
        [
            format!("sc create {PROJECT}/{BOX} --image kitchen-box-latest --port 3773 --nesting --kvm --vsock"),
            format!("sc create {PROJECT}/{BOX} --image kitchen-box-latest --port 3773 --kvm --vsock"),
        ]
    );
    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(phase(1).await?.outcome, Some(PhaseOutcome::Failed));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_kitchen_setup_toml_the_kitchen_cannot_read_stops_before_the_machine(
    app: Application,
) -> laravel::Result<()> {
    let _http = github_with(client::response().body("[features]\nkvm = \"sometimes\"\n"));
    let processes = process::fake().prevent_stray_processes();
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    processes.assert_nothing_ran();
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Failed);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_kitchen_setup_toml_in_toml_1_1_stops_before_the_machine(app: Application) -> laravel::Result<()> {
    // The Box reads the file with Python's tomllib, which reads TOML 1.0.
    let _http = github_with(
        client::response()
            .body("[secrets]\nAPI_KEY = {\n  description = \"the key of the test API\",\n  required = false,\n}\n"),
    );
    let processes = process::fake().prevent_stray_processes();
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    processes.assert_nothing_ran();
    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            "moyn-dev/kitchen's kitchen-setup.toml on the default branch is refused: TOML 1.0 is required: line 2 \
             has a line break inside an inline table, which only TOML 1.1 allows. Nothing was created or changed."
        )
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launch_the_queue_gives_up_on_is_failed_and_frees_the_box(app: Application) -> laravel::Result<()> {
    // `sc` cannot be run at all: an error of the Kitchen's, not of the launch. The test queue
    // runs the job once and gives up.
    let _processes = process::fake().prevent_stray_processes();
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_server_error();

    let job = Job::query().first().await?.expect("a job");
    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.failure
            .is_some_and(|failure| failure.starts_with("The Kitchen stopped during the launch."))
    );
    assert!(app::actions::jobs::unfinished(BOX).await?.is_none());
    app.assert_database_count("failed_jobs", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_job_that_was_given_up_as_lost_does_not_run_when_the_queue_delivers_it_late(
    app: Application,
) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    let _queue = queue::fake();
    let signed_in = sign_in_as_bob(&app).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;
    let lost = Job::query().first().await?.expect("a job");

    app.travel(106.minutes());
    let signed_in = sign_in_as_bob(&app).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to(format!("/jobs/{}", lost.id + 1));
    assert_eq!(Job::find_or_fail(lost.id).await?.state, JobState::Failed);

    app.job(LaunchBox {
        job: lost,
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_name_another_box_has_is_refused(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    let _queue = queue::fake();
    // `bob` with `kitchen-7` and `bob-kitchen` with `7` come to one name.
    let theirs = User::factory().create().await?;
    create!(BoxRecord {
        machine: "bob-kitchen-7-7",
        user_id: theirs.id,
        owner: "moyn-dev",
        repo: "7",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
    })
    .await?;
    let signed_in = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("read", "moyn-dev/kitchen-7"),
            ("issues", "moyn-dev/kitchen-7#7"),
        ])
        .await;

    app.post("/moyn-dev/kitchen-7/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/moyn-dev/kitchen-7/issues/7")
        .assert_session_where("status", |status: String| {
            status.starts_with("The Box name bob-kitchen-7-7 is taken by another Box.")
        });

    app.assert_database_count("box_jobs", 0).await;
    let record = BoxRecord::first_where(BoxRecord::machine.eq("bob-kitchen-7-7"))
        .await?
        .expect("the Box");
    assert_eq!((record.user_id, record.owner_and_repo()?.1.as_str()), (theirs.id, "7"));
    processes.assert_nothing_ran();

    Ok(())
}

/// Another owner's name is `<login>-<owner>-<repo>`, which a repository of the default owner can
/// come to as well: `acme/kitchen` and `moyn-dev/acme-kitchen`. The record still decides.
#[laravel::test(app = simulated_app)]
async fn a_default_owner_box_whose_name_another_owners_box_has_is_refused(app: Application) -> laravel::Result<()> {
    let processes = process::fake().prevent_stray_processes();
    let _queue = queue::fake();
    let other = LaunchTarget::from_words("acme/kitchen".parse()?, "repo", None)?;
    let name = box_name("bob", &other)?;
    assert_eq!(name.as_str(), "bob-acme-kitchen");
    let signed_in = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("read", "moyn-dev/acme-kitchen"),
        ])
        .await;
    // Bob's own Box, so only the target tells the two apart.
    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob signed in");
    create!(BoxRecord {
        machine: name.as_str(),
        user_id: bob.id,
        owner: "acme",
        repo: "kitchen",
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
    })
    .await?;

    app.post("/moyn-dev/acme-kitchen")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/moyn-dev/acme-kitchen")
        .assert_session_where("status", |status: String| {
            status.starts_with("The Box name bob-acme-kitchen is taken by another Box.")
        });

    app.assert_database_count("box_jobs", 0).await;
    let record = BoxRecord::first_where(BoxRecord::machine.eq("bob-acme-kitchen"))
        .await?
        .expect("the Box");
    assert_eq!(record.owner_and_repo()?.0, "acme");
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_line_of_sc_between_two_halves_of_a_box_line_does_not_open_the_log(_app: Application) -> laravel::Result<()> {
    use app::actions::job_log::{JobLog, Stream};

    let job = recorded_launch(JobState::Running).await?;
    let mut log = JobLog::open(&job).withhold_from("pairing");
    log.redact([
        "ghu_LauncherToken1234567890",
        "-----BEGIN KEY-----\nline-one-of-the-key\n-----END KEY-----",
    ]);

    log.output(Stream::Stdout, "== 4. box\ntoken ghu_Launcher").await?;
    log.output(Stream::Stderr, "sc: reconnecting\n").await?;
    log.output(Stream::Stdout, "Token1234567890\nline-one-of-the-key\n== 5. pai")
        .await?;
    log.output(Stream::Stderr, "sc: reconnecting\n").await?;
    log.output(
        Stream::Stdout,
        &format!("ring\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}"),
    )
    .await?;
    log.flush().await?;

    let stored = stored_log().await?;
    assert_eq!(
        stored,
        "sc: reconnecting\ntoken [redacted]\n[redacted]\nsc: reconnecting\n"
    );
    assert_eq!(log.withheld().len(), 1);

    Ok(())
}

#[laravel::test]
async fn the_box_files_travel_in_the_binary(_app: Application) -> laravel::Result<()> {
    let archive = app::actions::launch::box_files_archive(
        Some("[features]\n"),
        FirstThread::given(Some("Go"), None, None).as_ref(),
        "codex\t0.180.0\n",
    )?;
    let mut entries = Vec::new();
    for entry in tar::Archive::new(archive.as_slice()).entries()? {
        let entry = entry?;
        entries.push((entry.path()?.to_string_lossy().into_owned(), entry.header().mode()?));
    }

    for expected in [
        ("box/box.sh", 0o755),
        ("box/github-token.sh", 0o755),
        ("box/bin/gh", 0o755),
        ("box/kitchen.py", 0o755),
        ("box/mise.toml", 0o644),
        ("latest.tsv", 0o644),
        ("kitchen-setup.toml", 0o644),
        ("thread/message", 0o644),
        ("thread/provider", 0o644),
        ("thread/model", 0o644),
    ] {
        assert!(
            entries.contains(&(expected.0.to_owned(), expected.1)),
            "{expected:?} in {entries:?}"
        );
    }
    let without = app::actions::launch::box_files_archive(None, None, "")?;
    assert!(tar::Archive::new(without.as_slice()).entries()?.all(|entry| {
        let path = entry.unwrap().path().unwrap().into_owned();
        path.starts_with("box") || path == std::path::Path::new("latest.tsv")
    }));

    Ok(())
}

/// #574: a release newer than the Box image's tools and this Kitchen's own files reaches the Box by
/// the refresh alone: the Launch's `latest.tsv` names it, and no Kitchen release is needed.
#[laravel::test(app = simulated_app)]
async fn a_release_found_by_the_refresh_reaches_the_box_in_latest_tsv(app: Application) -> laravel::Result<()> {
    let newer = "0.999.0";
    for file in ["box/mise.toml", "box/README.md"] {
        assert!(
            !app::actions::launch::box_file(file).unwrap_or_default().contains(newer),
            "{newer} is newer than anything the Kitchen's Box files name"
        );
    }
    {
        let _upstream = client::fake()
            .with(
                "api.github.com/repos/openai/codex/releases*",
                json!([
                    {"tag_name": "rust-v1.0.0-alpha.1", "html_url": "https://github.com/openai/codex/releases/tag/a", "prerelease": true},
                    {"tag_name": format!("rust-v{newer}"), "html_url": "https://github.com/openai/codex/releases/tag/n", "prerelease": false},
                    {"tag_name": "rust-v0.174.0", "html_url": "https://github.com/openai/codex/releases/tag/o", "prerelease": false}
                ]),
            )
            .with("registry.npmjs.org/-/package/t3/dist-tags", json!({"latest": "0.1.42"}))
            .with("nodejs.org/dist/index.json", json!([{"version": "v25.0.0"}, {"version": "v24.30.1"}]))
            .with("app-updates.agilebits.com/*", 503)
            .with("api.github.com/repos/*/releases/latest", 404)
            .with("api.github.com/*", json!([]));
        app::actions::box_changes::upstream::refresh().await?;
    }
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    let sent = processes
        .ran()
        .into_iter()
        .find(|process| process.command().contains("tar -x -C"))
        .expect("the Box files were sent");
    assert!(
        sent.command()
            .contains("rm -rf ~/.kitchen-setup/kitchen-setup.toml ~/.kitchen-setup/latest.tsv"),
        "the last Launch's table goes first: {}",
        sent.command()
    );
    let mut table = None;
    for entry in tar::Archive::new(sent.input().unwrap_or_default()).entries()? {
        let mut entry = entry?;
        if entry.path()?.as_os_str() == "latest.tsv" {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text)?;
            table = Some(text);
        }
    }
    let table = table.expect("latest.tsv at the tar's root");
    let lines: Vec<&str> = table.lines().collect();
    assert!(lines.contains(&format!("codex\t{newer}").as_str()), "{table}");
    assert!(lines.contains(&"npm:t3\t0.1.42"), "{table}");
    assert!(
        lines.contains(&"node\t24.30.1"),
        "Node stays in its major line: {table}"
    );
    assert!(
        lines
            .contains(&"aqua:1password/cli\t-\tthe release lookup failed: app-updates.agilebits.com answered HTTP 503"),
        "{table}"
    );
    assert!(
        lines.iter().any(|line| line.starts_with("claude\t-\t")),
        "a tool with no release known says why: {table}"
    );
    Ok(())
}

fn target(repository: &str, kind: &str, number: Option<u64>) -> LaunchTarget {
    LaunchTarget::from_words(repository.parse().unwrap(), kind, number).unwrap()
}

fn named(login: &str, target: &LaunchTarget, default_owner: Option<&str>) -> String {
    BoxName::of(login, target, default_owner).unwrap().to_string()
}

#[test]
fn a_box_is_named_after_its_launcher_and_target() {
    let org = Some("moyn-dev");
    let issue = LaunchTarget::issue("moyn-dev/Kitchen.Setup".parse().unwrap(), 12);
    assert_eq!(named("Bob", &issue, org), "bob-kitchen-setup-12");
    let pull = target("moyn-dev/kitchen", "pull", Some(3));
    assert_eq!(named("bob", &pull, org), "bob-kitchen-pr3");
    assert_eq!(pull.path(), "/moyn-dev/kitchen/pull/3");
    let repository = target("moyn-dev/kitchen", "repo", None);
    assert_eq!(named("bob", &repository, org), "bob-kitchen");

    assert!(
        BoxName::of("0day", &issue, org).is_err(),
        "a Machine name starts with a letter"
    );
    assert!(LaunchTarget::from_words("moyn-dev/kitchen".parse().unwrap(), "issues", None).is_err());
    assert!(LaunchTarget::from_words("moyn-dev/kitchen".parse().unwrap(), "wiki", Some(1)).is_err());
}

/// Another Box's name ends in `-i<k>`, so a repository's second Box is never issue 2's (#547).
#[test]
fn another_box_is_named_apart_from_every_issue_and_pull_request() {
    let org = Some("moyn-dev");
    let first = BoxName::of("bob", &target("moyn-dev/kitchen", "repo", None), org).unwrap();
    let issue_2 = named("bob", &target("moyn-dev/kitchen", "issues", Some(2)), org);
    assert_eq!(first.instance(2).unwrap().as_str(), "bob-kitchen-i2");
    assert_ne!(first.instance(2).unwrap().as_str(), issue_2);
    let issue = BoxName::of("bob", &target("moyn-dev/kitchen", "issues", Some(7)), org).unwrap();
    assert_eq!(issue.instance(3).unwrap().as_str(), "bob-kitchen-7-i3");

    let long = format!("moyn-dev/{}", "k".repeat(56));
    let fits = BoxName::of("bob", &target(&long, "repo", None), org).unwrap();
    assert_eq!(fits.as_str().len(), 60);
    assert!(fits.instance(9).is_ok());
    assert!(fits.instance(10).is_err(), "no name past 63 characters");
}

/// The default owner's Boxes keep the names they had before other owners, byte for byte, so
/// records, archives and Machines from before stay theirs.
#[test]
fn a_box_of_the_default_owner_keeps_its_name() {
    for default_owner in ["moyn-dev", "Moyn-Dev", "MOYN-DEV"] {
        let org = Some(default_owner);
        assert_eq!(
            named("bob", &target("moyn-dev/kitchen", "repo", None), org),
            "bob-kitchen"
        );
        assert_eq!(
            named("bob", &target("Moyn-Dev/kitchen", "issues", Some(7)), org),
            "bob-kitchen-7"
        );
        assert_eq!(
            named("bob", &target("moyn-dev/kitchen", "pull", Some(12)), org),
            "bob-kitchen-pr12"
        );
        assert_eq!(
            named(
                "Ada_Lovelace.1815",
                &target("moyn-dev/Kitchen.Setup", "issues", Some(42)),
                org
            ),
            "ada-lovelace-1815-kitchen-setup-42"
        );
    }
}

#[test]
fn a_box_of_another_owner_has_the_owner_in_its_name() {
    let org = Some("moyn-dev");
    assert_eq!(
        named("bob", &target("7operatingsystem/kitchen", "repo", None), org),
        "bob-7operatingsystem-kitchen"
    );
    assert_eq!(
        named("bob", &target("7operatingsystem/kitchen", "issues", Some(7)), org),
        "bob-7operatingsystem-kitchen-7"
    );
    assert_eq!(
        named("bob", &target("Thieso2/Archiv.Old", "pull", Some(3)), org),
        "bob-thieso2-archiv-old-pr3"
    );
    // One repository name of two owners is two Boxes.
    assert_ne!(
        named("bob", &target("moyn-dev/kitchen", "repo", None), org),
        named("bob", &target("7operatingsystem/kitchen", "repo", None), org)
    );
    // Without a default owner every owner is another, the Kitchen's organization too.
    assert_eq!(
        named("bob", &target("moyn-dev/kitchen", "issues", Some(7)), None),
        "bob-moyn-dev-kitchen-7"
    );
}

#[test]
fn an_owner_that_makes_the_name_too_long_is_refused() {
    use app::actions::launch::{InvalidBoxName, Refusal};

    let org = Some("moyn-dev");
    let long = target(
        "seven-operating-system-incorporated/kitchen-setup-and-more",
        "issues",
        Some(12),
    );
    assert_eq!(
        named(
            "bob",
            &target("moyn-dev/kitchen-setup-and-more", "issues", Some(12)),
            org
        ),
        "bob-kitchen-setup-and-more-12"
    );
    let refused = BoxName::of("bob", &long, org).unwrap_err();
    assert!(
        matches!(refused, InvalidBoxName::Length { length: 65, .. }),
        "{refused:?}"
    );
    assert_eq!(
        Refusal::from(refused).to_string(),
        "the Box name \"bob-seven-operating-system-incorporated-kitchen-setup-and-more-12\" has 65 characters, \
         and a Machine name holds at most 63. Launch from a repository with a shorter name."
    );
}

#[laravel::test]
async fn the_last_pairing_link_the_box_printed_is_the_one(_app: Application) {
    use app::actions::pairing::PairingLinks;

    let links = PairingLinks::find(
        None,
        [
            "Pairing URL: http://evil.example/pair#token=x",
            "App link: t3code://evil.example",
            "Pairing id: pair-123",
            "Pairing URL: http://0.0.0.0:3773/pair#token=real",
            "App link: t3code://pair?token=real",
        ],
        Some("http://10.0.0.5:3773"),
    )
    .expect("links");

    assert_eq!(links.pairing_url, "http://10.0.0.5:3773/pair#token=real");
    assert_eq!(links.app_link, "t3code://pair?token=real");
}

/// The value of `name` on the stdin of the Launch's `box.sh secrets`, as bash reads it back.
fn handed(processes: &ProcessFake, name: &str) -> Option<String> {
    let invocations = processes.ran();
    let stdin = invocations
        .iter()
        .rev()
        .find(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())?;

    stdin
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{name}=")))
        .map(str::to_owned)
}

#[laravel::test(app = simulated_app)]
async fn each_launch_of_the_same_repository_gets_only_its_launchers_jot_token(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let bob = sign_in_as_bob(&app).await;
    let ada = sign_in(
        &app,
        &Person::new("ada")
            .reads("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7"),
    )
    .await;
    let bobs = "first-personal-value";
    let adas = "second-personal-value";
    let _jot = support::jot::identities(["bob", "ada"]);
    jot::set(&user("bob").await?, bobs).await?.unwrap();
    jot::set(&user("ada").await?, adas).await?.unwrap();

    for (browser, machine, own, other) in [(&bob, BOX, bobs, adas), (&ada, "ada-kitchen-7", adas, bobs)] {
        let processes = sc_for(machine, &machines, move |_: &Invocation| {
            process::result().output(format!("echo {own}\n== 9. {own}\n{}", box_output()))
        });
        app.post("/moyn-dev/kitchen/issues/7")
            .with_cookies_from(browser)
            .await
            .assert_redirect();

        assert_eq!(handed(&processes, "KITCHEN_JOT_TOKEN").as_deref(), Some(own));
        assert!(!secrets_sent(&processes).contains(other));
        assert!(ran(&processes, own).is_empty());
        let job = Job::first_where(Job::machine.eq(machine)).await?.expect("a job");
        assert_eq!(job.state, JobState::Done);
        assert!(job.launcher_alone);
        let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
            .await?
            .expect("a Box");
        assert!(!record.audience().admits_others());
    }

    let log = stored_log().await?;
    assert_eq!(log.matches("echo [redacted]").count(), 2);
    assert_eq!(phase(9).await?.name, "[redacted]");
    assert!(!log.contains(bobs) && !log.contains(adas));
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn removing_a_jot_token_stops_delivery_but_keeps_the_box_private_and_its_archive_redacted(
    app: Application,
) -> laravel::Result<()> {
    let machines = Machines::default();
    let token = "old-personal-value";
    let bob = sign_in_as_bob(&app).await;
    let _jot = support::jot::identities(["bob"]);
    jot::set(&user("bob").await?, token).await?.unwrap();
    {
        let processes = sc(&machines, box_output());
        app.post("/moyn-dev/kitchen/issues/7")
            .with_cookies_from(&bob)
            .await
            .assert_redirect();
        assert_eq!(handed(&processes, "KITCHEN_JOT_TOKEN").as_deref(), Some(token));
    }

    app.delete("/jot")
        .with_cookies_from(&sign_in_as_bob(&app).await)
        .await
        .assert_redirect_to("/jot");
    let processes = sc(&machines, box_output());
    launch_as_bob(&app).await;
    assert_eq!(ran(&processes, "box.sh secrets").len(), 1);
    assert_eq!(handed(&processes, "KITCHEN_JOT_TOKEN"), None);
    let record = the_box().await?;
    assert!(!record.audience().admits_others());
    let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
    assert_eq!(job.state, JobState::Done);
    assert!(job.launcher_alone);

    let archive = deleted_archive("bob", "kitchen", 7).await?;
    given_secrets::keep_for(BOX, record.created_at, archive.id).await?;
    given_secrets::forget_stored(archive.id).await?;
    assert_eq!(Redactor::of_archive(&archive).await?.text(token), "[secret]");
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_previously_shared_box_does_not_receive_a_new_personal_jot_token(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    {
        let _processes = sc(&machines, box_output());
        launch_as_bob(&app).await;
        assert!(the_box().await?.audience().admits_others());
    }
    let _jot = support::jot::identities(["bob"]);
    jot::set(&user("bob").await?, "new-personal-value").await?.unwrap();
    let processes = sc(&machines, box_output());
    launch_as_bob(&app).await;
    assert_eq!(ran(&processes, "box.sh secrets").len(), 1);
    assert!(!secrets_sent(&processes).contains("new-personal-value"));
    assert_eq!(handed(&processes, "KITCHEN_JOT_TOKEN"), None);
    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_box_gets_the_apps_token_for_its_repository_and_no_persons_token(app: Application) -> laravel::Result<()> {
    let http = github_with(404);
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    // Minted for this repository alone, at what the launcher may do there.
    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_write()));
    // What the Box receives holds no token or refresh token of the launcher.
    let secrets = ran(&processes, "box.sh secrets");
    assert_eq!(secrets.len(), 1);
    for process in processes.ran() {
        let input = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        assert!(
            !input.contains("ghu_LauncherToken1234567890") && !input.contains("ghr_LauncherRefresh"),
            "{}",
            process.command()
        );
    }
    let stdin = processes
        .ran()
        .iter()
        .find(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())
        .unwrap_or_default();
    assert!(!stdin.contains("GH_REFRESH") && !stdin.contains("ghr_"), "{stdin}");
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(BOX_TOKEN));
    let secret = handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret");
    assert!(secret.starts_with("kitchen_box_") && secret.len() == 52, "{secret}");

    // The record keeps the secret's hash, never the secret.
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    let hash = record.github_renewal_hash.expect("the secret's hash");
    assert_eq!(hash.len(), 64);
    assert!(!hash.contains(&secret[12..]));
    // The Box is for the repository GitHub knows by this id, whatever it is called later.
    assert_eq!(record.github_repository_id, Some(REPOSITORY_ID));

    Ok(())
}

/// #337: `APP_KEY` changed without `APP_PREVIOUS_KEYS` on a Kitchen with its own App. The App's
/// key is read before any value the log must hide, and it cannot be read either. The Launch stops
/// once with the sentence an operator can act on, and the queue does not try it again.
#[laravel::test(app = live_app)]
async fn a_launch_stops_when_the_apps_secrets_cannot_be_read(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .prevent_stray_requests();
    let processes = process::fake().prevent_stray_processes();
    let job = recorded_launch(JobState::Queued).await?;
    laravel::db::query!(
        "UPDATE github_apps SET private_key = 'written with another key', client_secret = 'written with another key', \
         webhook_secret = 'written with another key'"
    )
    .update()
    .await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed, "{job:?}");
    assert_eq!(job.failure.as_deref(), Some(UNREADABLE));
    processes.assert_nothing_ran();
    http.assert_not_sent(|request| request.url().ends_with("/access_tokens"));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_permission_the_app_lacks_stops_the_launch_with_what_to_accept(app: Application) -> laravel::Result<()> {
    let narrowed = json!({ "contents": "write", "issues": "read", "members": "read", "metadata": "read", "pull_requests": "write" });
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn-dev" }, "repository_selection": "all", "permissions": narrowed, "suspended_at": null }]),
        )
        .prevent_stray_requests();
    installed(narrowed.clone()).await?;
    let processes = process::fake().prevent_stray_processes();
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(
        failure.contains("has not granted issues: write, which a Box needs.")
            && failure.contains("https://github.com/organizations/moyn-dev/settings/installations/77")
            && failure.ends_with("Nothing was created or changed."),
        "{failure}"
    );
    assert!(stored_log().await?.contains("has not granted issues: write"));
    // No fallback: nothing reached a Box, and no token was minted.
    processes.assert_nothing_ran();
    http.assert_not_sent(|request| request.url().ends_with("/access_tokens"));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_renews_with_its_launchs_secret_until_it_is_launched_again(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;
    let first = handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret");
    app.post("/api/github-token")
        .form([("secret", first.as_str())])
        .await
        .assert_ok()
        .assert_see("access_token=ghs_");

    let signed_in = sign_in_as_bob(&app).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;
    let second = handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret");
    assert_ne!(first, second);

    app.post("/api/github-token")
        .form([("secret", first.as_str())])
        .await
        .assert_forbidden();
    app.post("/api/github-token")
        .form([("secret", second.as_str())])
        .await
        .assert_ok();

    Ok(())
}

/// The reviewer's finding 4: a Box never gives more than its launcher has.
#[laravel::test(app = live_app)]
async fn a_launcher_who_can_only_read_gets_a_box_whose_token_only_reads(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_reader())
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with("api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml", 404)
        .prevent_stray_requests();
    installed(granted()).await?;
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    http.assert_sent(|request| is_box_mint(request, REPOSITORY_ID, &box_read()));
    http.assert_not_sent(|request| {
        let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
        request.url().ends_with("/access_tokens") && body["permissions"]["contents"] == "write"
    });
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(BOX_TOKEN));
    let log = stored_log().await?;
    assert!(log.contains("for moyn-dev/kitchen, read access"), "{log}");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_box_takes_githubs_long_token_whole(app: Application) -> laravel::Result<()> {
    let long = stateless_token();
    let minted = long.clone();
    let _http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(MINT_PATH, move |request: &client::Request| {
            let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
            minted_as(&minted, body["permissions"].clone(), REPOSITORY_ID, "moyn-dev/kitchen")
        })
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with("api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml", 404)
        .prevent_stray_requests();
    installed(granted()).await?;
    let machines = Machines::default();
    // A tool on the Box echoes the token it was given.
    let processes = sc(&machines, |process: &Invocation| {
        let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        process::result().output(format!("{stdin}{}", box_output()))
    });
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert!(long.len() > 500 && long.contains('.') && long.contains('-'));
    assert_eq!(handed(&processes, "GH_TOKEN"), Some(long.clone()));
    let log = stored_log().await?;
    assert!(
        !log.contains("ghs_") && !log.contains(&long[40..80]) && !log.contains(&long[400..440]),
        "{log}"
    );

    Ok(())
}

/// A launch whose connection ends before the Box wrote its secrets: `box.sh secrets` failed.
fn secrets_not_written() -> impl Fn(&Invocation) -> process::FakeResult + Send + Sync {
    |_| {
        process::result()
            .output("box.sh: the secrets could not be written\n")
            .exit_code(1)
    }
}

#[laravel::test(app = simulated_app)]
async fn a_launch_that_fails_before_the_box_has_its_new_secret_leaves_the_old_one_working(
    app: Application,
) -> laravel::Result<()> {
    let machines = Machines::default();
    let renewed = |secret: String| {
        let app = &app;
        async move { app.post("/api/github-token").form([("secret", secret.as_str())]).await }
    };
    let first = {
        let processes = sc(&machines, box_output());
        let signed_in = sign_in_as_bob(&app).await;
        app.post("/moyn-dev/kitchen/issues/7")
            .with_cookies_from(&signed_in)
            .await;
        handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
    };
    renewed(first.clone()).await.assert_ok();

    {
        let _processes = sc(&machines, secrets_not_written());
        let signed_in = sign_in_as_bob(&app).await;
        app.post("/moyn-dev/kitchen/issues/7")
            .with_cookies_from(&signed_in)
            .await;
    }
    let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
    assert_eq!(job.state, JobState::Failed);

    // The Box still holds the first Launch's secret, and nothing else.
    renewed(first.clone()).await.assert_ok().assert_see("access_token=ghs_");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launch_that_fails_after_the_box_took_its_new_secret_ends_the_old_one(
    app: Application,
) -> laravel::Result<()> {
    let machines = Machines::default();
    let renewed = |secret: String| {
        let app = &app;
        async move { app.post("/api/github-token").form([("secret", secret.as_str())]).await }
    };
    let first = {
        let processes = sc(&machines, box_output());
        let signed_in = sign_in_as_bob(&app).await;
        app.post("/moyn-dev/kitchen/issues/7")
            .with_cookies_from(&signed_in)
            .await;
        handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
    };

    // The secrets were written (`== 4. box` follows them), and the Box's setup then failed.
    let second = {
        let processes = sc(&machines, |_: &Invocation| {
            process::result()
                .output("== 4. box\n-- repo: clone moyn-dev/kitchen\nfatal: no\n")
                .exit_code(1)
        });
        let signed_in = sign_in_as_bob(&app).await;
        app.post("/moyn-dev/kitchen/issues/7")
            .with_cookies_from(&signed_in)
            .await;
        handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
    };
    assert_ne!(first, second);

    renewed(second).await.assert_ok();
    renewed(first).await.assert_forbidden();

    Ok(())
}

/// The Box wrote its secrets, and the connection ended before `== 4. box` reached the Kitchen.
fn written_and_lost() -> impl Fn(&Invocation) -> process::FakeResult + Send + Sync {
    |_| process::result().output("").exit_code(255)
}

async fn launch_as_bob(app: &Application) {
    let signed_in = sign_in_as_bob(app).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;
}

async fn renew_with(app: &Application, secret: &str) -> TestResponse {
    app.post("/api/github-token").form([("secret", secret)]).await
}

/// The second review's finding: the Box took a secret the Kitchen did not see it take, and the
/// Launch after that failed before the Box wrote anything.
#[laravel::test(app = simulated_app)]
async fn a_box_that_took_a_secret_unseen_keeps_a_working_one_through_the_launches_after(
    app: Application,
) -> laravel::Result<()> {
    let machines = Machines::default();
    let first = {
        let processes = sc(&machines, box_output());
        launch_as_bob(&app).await;
        handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
    };
    // The Box holds the second Launch's secret from here on.
    let second = {
        let processes = sc(&machines, written_and_lost());
        launch_as_bob(&app).await;
        handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
    };
    assert_ne!(first, second);
    let third = {
        let processes = sc(&machines, secrets_not_written());
        launch_as_bob(&app).await;
        handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
    };
    // The Box may hold the pending secret already, so no third is made beside it.
    assert_eq!(third, second);

    // Nothing proved yet which of the two the Box holds, so the old one renews too.
    renew_with(&app, &first).await.assert_ok();
    renew_with(&app, &second)
        .await
        .assert_ok()
        .assert_see("access_token=ghs_");
    // The Box's renewal was its proof.
    renew_with(&app, &first).await.assert_forbidden();
    renew_with(&app, &second).await.assert_ok();

    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    assert_eq!(record.github_renewal_next_hash, None);
    assert_eq!(record.github_renewal_next, None);

    Ok(())
}

/// The same job delivered a second time, after its first attempt died with the worker: the Box
/// may hold the first attempt's secret.
#[laravel::test(app = simulated_app)]
async fn the_second_attempt_of_a_launch_sends_the_secret_the_first_attempt_sent(
    app: Application,
) -> laravel::Result<()> {
    let machines = Machines::default();
    let first = {
        let processes = sc(&machines, box_output());
        launch_as_bob(&app).await;
        handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
    };
    let second = {
        let processes = sc(&machines, written_and_lost());
        launch_as_bob(&app).await;
        handed(&processes, "GH_RENEWAL_SECRET").expect("a renewal secret")
    };
    // As a worker that was killed leaves the job, and as the queue delivers it again.
    let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
    let jobs = Job::query().filter(Job::id.eq(job.id));
    laravel::model::update!(jobs {
        state: JobState::Running,
        failure: None::<String>,
    })
    .await?;
    let token = crypt::encrypt(
        SimulatedPerson {
            login: "bob".to_owned(),
            member: true,
            repositories: [("moyn-dev/kitchen".parse()?, RepositoryAccess::Read)].into(),
            ..SimulatedPerson::default()
        }
        .token()?,
    )?;

    let processes = sc(&machines, box_output());
    app.job(LaunchBox {
        job: Job {
            state: JobState::Queued,
            ..job.clone()
        },
        token,
        thread: None,
        update_t3: None,
    })
    .attempt(2)
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert_eq!(handed(&processes, "GH_RENEWAL_SECRET"), Some(second.clone()));
    // The launch log reached phase 4: the Box's proof, without a renewal.
    renew_with(&app, &first).await.assert_forbidden();
    renew_with(&app, &second).await.assert_ok();

    Ok(())
}

const KNOWN: &[(u64, &str)] = &[
    (REPOSITORY_ID, "moyn-dev/kitchen"),
    (STUDIO_ID, "moyn-dev/studio"),
    (DOCS_ID, "moyn-dev/docs"),
];

/// GitHub for a Launch of `moyn-dev/kitchen#7` whose `kitchen-setup.toml` asks for `siblings`.
/// The launcher has `own` access to the repository; a test adds what GitHub says of each sibling.
fn github_asked_for(siblings: &str, own: Value) -> client::HttpFake {
    client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", own)
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            client::response().body(format!("[github]\nrepositories = [{siblings}]\n")),
        )
        .prevent_stray_requests()
}

fn mints_sent(http: &client::HttpFake) -> Vec<Value> {
    http.sent().iter().filter_map(minted_ids).collect()
}

/// What `box.sh secrets` read on stdin.
fn secrets_sent(processes: &ProcessFake) -> String {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())
        .collect()
}

/// Nothing ran that makes or changes a Machine: at most the Launch Project was listed.
fn assert_no_machine_was_touched(processes: &ProcessFake) {
    let touched: Vec<String> = processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .filter(|command| !command.starts_with("sc ls "))
        .collect();
    assert!(touched.is_empty(), "{touched:?}");
}

async fn the_box() -> laravel::Result<BoxRecord> {
    Ok(BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box's record"))
}

/// A token for more than the launcher may do: a sibling they only read in a write token, a
/// repository of another owner, a repository GitHub hides from them.
#[laravel::test(app = live_app)]
async fn a_box_token_also_reaches_the_siblings_its_launcher_may_write_to_and_no_other(
    app: Application,
) -> laravel::Result<()> {
    let http = github_asked_for(r#""studio", "docs", "ghost", "Kitchen", "moved""#, a_writer())
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(
            "api.github.com/repos/moyn-dev/docs",
            a_repository(DOCS_ID, "moyn-dev/docs", "read"),
        )
        .with("api.github.com/repos/moyn-dev/ghost", 404)
        // GitHub follows a name to the Box's own repository, and to one that left the organization.
        .with("api.github.com/repos/moyn-dev/Kitchen", a_writer())
        .with(
            "api.github.com/repos/moyn-dev/moved",
            a_repository(5003, "elsewhere/moved-on", "write"),
        )
        .with(MINT_PATH, mints_among(KNOWN));
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert_eq!(
        mints_sent(&http),
        [json!([REPOSITORY_ID]), json!([REPOSITORY_ID, STUDIO_ID])],
        "the token of every Launch first, then the one for the Box, by id"
    );
    http.assert_sent(|request| {
        let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
        request.url().ends_with("/access_tokens") && body["permissions"] == box_write()
    });
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(SET_TOKEN));
    // The first token reaches nobody, and the Box reads each name once.
    for process in processes.ran() {
        let input = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        assert!(!input.contains(BOX_TOKEN), "{}", process.command());
    }
    let sent = secrets_sent(&processes);
    assert_eq!(sent.matches("GH_TOKEN=").count(), 1);
    assert_eq!(sent.matches("GH_TOKEN_EXPIRES_AT=").count(), 1);

    let log = stored_log().await?;
    let lines: Vec<&str> = log.lines().filter(|line| line.starts_with("github: ")).collect();
    assert_eq!(
        lines,
        [
            "github: the Kitchen's GitHub App token for moyn-dev/kitchen, write access",
            "github: it also reaches studio",
            "github: it does not reach docs, ghost, moved. For each of them, the launcher has less than write \
             access there or none, or moyn-dev has no such repository. One token has one access for all its \
             repositories.",
        ],
        "{log}"
    );
    assert!(!log.contains("moved-on") && !log.contains("elsewhere"), "{log}");
    // The sibling lines stand in phase 1, before the Launch Project is asked for anything.
    let machine_phase = phase(1).await?;
    let in_the_machine_phase = JobLine::query()
        .filter(JobLine::text.like("github: it %") & JobLine::job_phase_id.eq(machine_phase.id))
        .count()
        .await?;
    assert_eq!(in_the_machine_phase, 2, "{log}");
    assert!(
        log.find("github: it does not reach") < log.find("Machine created."),
        "{log}"
    );

    // The record keeps what was asked, the names that were left out among them.
    assert_eq!(
        the_box().await?.siblings(),
        app::actions::launch::Siblings::of(&["studio", "docs", "ghost", "Kitchen", "moved"]).unwrap()
    );
    // The log names the siblings, so the job is the launcher's alone, as the Box is.
    assert!(Job::find_or_fail(job.id).await?.launcher_alone);
    assert!(!the_box().await?.audience().admits_others());

    Ok(())
}

/// A token raised to what the launcher may do on a sibling.
#[laravel::test(app = live_app)]
async fn a_reader_of_the_boxs_repository_gets_a_read_token_that_reaches_the_siblings_they_can_read(
    app: Application,
) -> laravel::Result<()> {
    let http = github_asked_for(r#""studio", "docs", "ghost""#, a_reader())
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(
            "api.github.com/repos/moyn-dev/docs",
            a_repository(DOCS_ID, "moyn-dev/docs", "read"),
        )
        .with("api.github.com/repos/moyn-dev/ghost", 404)
        .with(MINT_PATH, mints_among(KNOWN));
    let machines = Machines::default();
    let _processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(
        mints_sent(&http),
        [json!([REPOSITORY_ID]), json!([REPOSITORY_ID, STUDIO_ID, DOCS_ID])]
    );
    http.assert_not_sent(|request| {
        let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
        request.url().ends_with("/access_tokens") && body["permissions"] != box_read()
    });
    let log = stored_log().await?;
    assert!(log.contains("github: it also reaches studio, docs\n"), "{log}");
    assert!(
        log.contains(
            "github: it does not reach ghost. For each of them, the launcher has no access there, or moyn-dev has \
             no such repository.\n"
        ),
        "{log}"
    );

    Ok(())
}

/// The additive rule: a Launch of a repository whose `kitchen-setup.toml` has no `[github]` sends
/// GitHub the requests it sent before sibling repositories existed, in that order, and writes
/// the log it wrote then. Both lists are what this test printed on `origin/main` (1b3adff).
#[laravel::test(app = live_app)]
async fn a_launch_without_siblings_asks_github_and_logs_what_it_did_before_siblings(
    app: Application,
) -> laravel::Result<()> {
    let http = github_with(client::response().body("[setup]\napt = [\"jq\"]\n"));
    installed(granted()).await?;
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    let requests: Vec<String> = http
        .sent()
        .iter()
        .map(|request| {
            let ids = minted_ids(request).map_or_else(String::new, |ids| format!(" {ids}"));
            format!("{} {}{ids}", request.method(), request.url())
        })
        .collect();
    assert_eq!(requests, REQUESTS_BEFORE_SIBLINGS, "{requests:#?}");
    let phases = JobPhase::query().order_by(JobPhase::id.asc()).get().await?;
    let mut log = Vec::new();
    for line in JobLine::query().order_by(JobLine::id.asc()).get().await? {
        let phase = phases
            .iter()
            .find(|phase| Some(phase.id) == line.job_phase_id)
            .map_or_else(|| "-".to_owned(), |phase| phase.number.to_string());
        log.push(format!("{phase}: {}", line.text));
    }
    assert_eq!(log, LOG_BEFORE_SIBLINGS, "{log:#?}");
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(BOX_TOKEN));
    assert_eq!(the_box().await?.github_siblings, None);
    assert!(!Job::find_or_fail(job.id).await?.launcher_alone);

    Ok(())
}

const REQUESTS_BEFORE_SIBLINGS: &[&str] = &[
    "GET https://api.github.com/repos/moyn-dev/kitchen",
    "POST https://api.github.com/app/installations/77/access_tokens [4711]",
    "GET https://api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7",
    "GET https://api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
];

const LOG_BEFORE_SIBLINGS: &[&str] = &[
    "-: github: the Kitchen's GitHub App token for moyn-dev/kitchen, write access",
    "1: kitchen-setup.toml: from the default branch",
    "1: creating from kitchen-box-latest, with nesting, with /dev/kvm",
    "1: Machine created.",
    "3: -- packages: apt",
    "3:    already 0s",
    "4: -- repo: clone moyn-dev/kitchen",
    "4:    done 3s",
    "4: Thread path: /threads/abc",
    "5: The Box has no public hostname: the Launch Project has no Project Domain. Its links are on its private address, 10.0.0.5, on the tenant's network.",
];

/// At a Launch a sibling GitHub fails to answer about is an error, not "no access": nothing
/// exists yet, so the Launch stops before the Machine and before a token.
#[laravel::test(app = live_app)]
async fn a_sibling_github_fails_to_answer_about_stops_the_launch_before_the_machine(
    app: Application,
) -> laravel::Result<()> {
    let http = github_asked_for(r#""studio", "docs""#, a_writer())
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with("api.github.com/repos/moyn-dev/docs", 502)
        .with(MINT_PATH, mints_among(KNOWN));
    let processes = sc(&Machines::default(), box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_failed();

    assert_no_machine_was_touched(&processes);
    assert_eq!(
        mints_sent(&http),
        [json!([REPOSITORY_ID])],
        "no token was asked for the siblings"
    );

    Ok(())
}

/// GitHub refuses a mint for several ids without saying which one it refuses.
#[laravel::test(app = live_app)]
async fn a_launch_stops_when_github_gives_no_token_for_the_siblings_together(app: Application) -> laravel::Result<()> {
    // GitHub gives the installation no token for moyn-dev/studio.
    const WITHOUT_STUDIO: &[(u64, &str)] = &[(REPOSITORY_ID, "moyn-dev/kitchen")];
    let _http = github_asked_for(r#""studio""#, a_writer())
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn-dev" }, "repository_selection": "all", "permissions": granted(), "suspended_at": null }]),
        )
        .with(MINT_PATH, mints_among(WITHOUT_STUDIO));
    let processes = sc(&Machines::default(), box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(
        failure.contains("a token for moyn-dev/kitchen alone, and none for it together with the sibling repositories")
            && failure.ends_with("Nothing was created or changed."),
        "{failure}"
    );
    assert_no_machine_was_touched(&processes);

    Ok(())
}

/// GitHub's answer to the mint decides what the token is for, whatever was asked. One that
/// names a repository less, one more, another one, or a sibling under a name its launcher was
/// not asked about, is handed to nobody.
#[laravel::test(app = live_app)]
async fn a_token_github_minted_for_other_repositories_than_asked_reaches_no_box(
    app: Application,
) -> laravel::Result<()> {
    let own = json!({ "id": REPOSITORY_ID, "full_name": "moyn-dev/kitchen" });
    let studio = json!({ "id": STUDIO_ID, "full_name": "moyn-dev/studio" });
    let docs = json!({ "id": DOCS_ID, "full_name": "moyn-dev/docs" });
    let job = recorded_launch(JobState::Queued).await?;

    for (attempt, named) in [
        json!([own]),
        json!([own, studio, docs]),
        json!([own, docs]),
        json!([own, { "id": STUDIO_ID, "full_name": "moyn-dev/secret-plans" }]),
    ]
    .into_iter()
    .enumerate()
    {
        let _http = github_asked_for(r#""studio""#, a_writer())
            .with(
                "api.github.com/repos/moyn-dev/studio",
                a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
            )
            .with(MINT_PATH, move |request: &client::Request| {
                let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
                // The token of every Launch, for the Box's repository alone, is as asked.
                if body["repository_ids"] == json!([REPOSITORY_ID]) {
                    return minted_as(
                        BOX_TOKEN,
                        body["permissions"].clone(),
                        REPOSITORY_ID,
                        "moyn-dev/kitchen",
                    );
                }
                client::response().status(201).json(json!({
                    "token": SET_TOKEN,
                    "expires_at": "2099-01-01T00:00:00Z",
                    "permissions": body["permissions"],
                    "repositories": named,
                }))
            });
        // A Launch Project that would take the token, so that one handed on is seen.
        let processes = sc(&Machines::default(), box_output());

        app.job(LaunchBox {
            job: job.clone(),
            token: github_token()?,
            thread: None,
            update_t3: None,
        })
        .attempt(attempt as u32 + 1)
        .await
        .assert_failed();

        assert_eq!(handed(&processes, "GH_TOKEN"), None);
        assert_no_machine_was_touched(&processes);
    }

    Ok(())
}

/// Simulated GitHub goes the same way as the real one, so the E2E can read from the launch log
/// and from who sees the Box what a real token would be for.
#[laravel::test(app = simulated_app)]
async fn with_simulated_github_a_launch_names_the_siblings_and_the_box_is_its_launchers_alone(
    app: Application,
) -> laravel::Result<()> {
    let machines = Machines::default();
    let _processes = sc(&machines, box_output());
    let bob = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("write", "moyn-dev/kitchen,moyn-dev/studio"),
            ("read", "moyn-dev/docs"),
            ("issues", "moyn-dev/kitchen#7"),
            (
                "kitchen_setup",
                "[github]\nrepositories = [\"studio\", \"docs\", \"ghost\"]\n",
            ),
        ])
        .await;
    let ada = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "ada"),
            ("admin", "moyn-dev/kitchen"),
        ])
        .await;

    app.post("/moyn-dev/kitchen/issues/7").with_cookies_from(&bob).await;

    let job = Job::query().first().await?.expect("a job");
    assert_eq!(job.state, JobState::Done);
    let log = stored_log().await?;
    let lines: Vec<&str> = log.lines().filter(|line| line.starts_with("github: it ")).collect();
    assert_eq!(
        lines,
        [
            "github: it also reaches studio",
            "github: it does not reach docs, ghost. For each of them, the launcher has less than write \
             access there or none, or moyn-dev has no such repository. One token has one access for all its \
             repositories.",
        ],
        "{log}"
    );
    assert_eq!(
        app::actions::github::simulated_reach(&"moyn-dev/kitchen".parse()?).await?,
        Some(vec!["studio".to_owned()])
    );
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&ada)
        .await
        .assert_not_found();
    app.get("/?view=others")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .assert_dont_see(BOX);
    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_see("github: it also reaches studio");

    Ok(())
}

const AUDIENCE_IS_FIXED: &str = "bob-kitchen-7 is a Box of moyn-dev/kitchen: its kitchen-setup.toml asks for a GitHub \
    token that also reaches sibling repositories, and this Box was made without one. A Box with such a token is its \
    launcher's alone, and everyone who can write to the Box's repository could already reach this Box: they may \
    keep an open terminal or a copy of its renewal secret, and they may not be allowed to use the sibling \
    repositories. Delete the Box and launch again: the new Box is its launcher's alone from the start. Nothing was \
    created or changed.";

/// GitHub for a Launch that asks for `studio`, which the launcher may write to.
fn github_asked_for_studio() -> client::HttpFake {
    github_asked_for(r#""studio""#, a_writer())
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(MINT_PATH, mints_among(KNOWN))
}

/// A Box's audience is fixed when the Box is made. A shared Box that began to ask for siblings
/// became its launcher's alone while a writer still held an open terminal or a copy of its
/// renewal secret, and the Machine with whatever they left on it was used again.
#[laravel::test(app = live_app)]
async fn a_shared_box_that_has_a_machine_gets_no_token_for_siblings(app: Application) -> laravel::Result<()> {
    let http = github_asked_for_studio();
    let machines = Machines::new(Mutex::new(vec![BOX]));
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.failure.as_deref(), Some(AUDIENCE_IS_FIXED));
    // Nothing changed: the Box and the job are still for the repository, no list is stored, and
    // the one token that was minted reached nobody.
    assert!(!job.launcher_alone);
    let record = the_box().await?;
    assert_eq!(record.github_siblings, None);
    assert!(record.audience().admits_others());
    assert_eq!(mints_sent(&http), [json!([REPOSITORY_ID])]);
    http.assert_not_sent(|request| request.url().ends_with("/repos/moyn-dev/studio"));
    assert_no_machine_was_touched(&processes);
    let log = stored_log().await?;
    assert!(!log.contains("it also reaches"), "{log}");

    Ok(())
}

/// The Machine may be gone while a copy of the renewal secret is not: it renews by the record.
#[laravel::test(app = live_app)]
async fn a_shared_box_that_ever_held_a_renewal_secret_gets_no_token_for_siblings(
    app: Application,
) -> laravel::Result<()> {
    let http = github_asked_for_studio();
    let processes = sc(&Machines::default(), box_output());
    let job = recorded_launch(JobState::Queued).await?;
    for held in ["github_renewal_hash", "github_renewal_next_hash"] {
        let mut record = the_box().await?;
        let hash = Some("a".repeat(64));
        match held {
            "github_renewal_hash" => {
                update!(record {
                    github_renewal_hash: hash,
                    github_renewal_next_hash: None
                })
                .await?
            }
            _ => {
                update!(record {
                    github_renewal_hash: None,
                    github_renewal_next_hash: hash
                })
                .await?
            }
        };

        app.job(LaunchBox {
            job: job.clone(),
            token: github_token()?,
            thread: None,
            update_t3: None,
        })
        .await
        .assert_succeeded();

        let mut job = Job::find_or_fail(job.id).await?;
        assert_eq!(job.failure.as_deref(), Some(AUDIENCE_IS_FIXED), "{held}");
        assert!(!job.launcher_alone, "{held}");
        assert_eq!(the_box().await?.github_siblings, None, "{held}");
        assert_no_machine_was_touched(&processes);
        update!(job {
            state: JobState::Queued,
            failure: None
        })
        .await?;
    }
    assert_eq!(mints_sent(&http), [json!([REPOSITORY_ID]), json!([REPOSITORY_ID])]);

    Ok(())
}

/// A Box that is its launcher's alone already was never anyone else's to reach, so its Machine
/// is no reason to refuse: launching it again is how a Box is repaired.
#[laravel::test(app = live_app)]
async fn a_box_that_is_its_launchers_alone_is_launched_again_with_its_siblings(
    app: Application,
) -> laravel::Result<()> {
    let _http = github_asked_for_studio();
    let machines = Machines::new(Mutex::new(vec![BOX]));
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;
    // Its first Launch asked for a sibling, and a later one for none.
    let earlier = app::actions::launch::Siblings::of(&["docs"]).unwrap();
    app::actions::box_github::note_asked(&the_box().await?, &earlier).await?;
    app::actions::box_github::note_asked(&the_box().await?, &Default::default()).await?;
    assert!(!the_box().await?.audience().admits_others());

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(SET_TOKEN));
    assert_eq!(
        the_box().await?.siblings(),
        app::actions::launch::Siblings::of(&["studio"]).unwrap()
    );

    Ok(())
}

/// GitHub for a Launch of `moyn-dev/kitchen#7` whose branch `issues/7` exists. Its
/// `kitchen-setup.toml` is `on_branch` there and `on_default` on the default branch, where
/// `None` is no file.
fn github_with_a_branch(on_branch: &'static str, on_default: Option<&'static str>) -> client::HttpFake {
    client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(
            "api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7",
            json!({ "ref": "refs/heads/issues/7" }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml*",
            move |request: &client::Request| match (request.url().contains("ref=issues"), on_default) {
                (true, _) => client::response().body(on_branch),
                (false, Some(text)) => client::response().body(text),
                (false, None) => client::response().status(404),
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(
            "api.github.com/repos/moyn-dev/docs",
            a_repository(DOCS_ID, "moyn-dev/docs", "write"),
        )
        .with(MINT_PATH, mints_among(KNOWN))
        .prevent_stray_requests()
}

/// The reads of `kitchen-setup.toml` a Launch sent: `branch` for one of a named branch,
/// `default` for one of the default branch.
fn file_reads(http: &client::HttpFake) -> Vec<&'static str> {
    http.sent()
        .iter()
        .filter(|request| request.url().contains("/contents/kitchen-setup.toml"))
        .map(|request| {
            if request.url().contains("ref=") {
                "branch"
            } else {
                "default"
            }
        })
        .collect()
}

/// Anyone who can push a branch chooses that branch's `kitchen-setup.toml`, and the branch's
/// setup code runs on the Box with the Box's token. So a branch alone must not decide what a
/// launcher's token reaches: a sibling counts only when the default branch names it too.
#[laravel::test(app = live_app)]
async fn a_sibling_only_the_launched_branch_names_is_not_asked_for(app: Application) -> laravel::Result<()> {
    let http = github_with_a_branch(
        "[github]\nrepositories = [\"studio\", \"docs\"]\n",
        Some("[github]\nrepositories = [\"Studio\"]\n"),
    );
    let processes = sc(&Machines::default(), box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert_eq!(file_reads(&http), ["branch", "default"]);
    assert_eq!(
        mints_sent(&http),
        [json!([REPOSITORY_ID]), json!([REPOSITORY_ID, STUDIO_ID])]
    );
    http.assert_not_sent(|request| request.url().ends_with("/repos/moyn-dev/docs"));
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(SET_TOKEN));
    let log = stored_log().await?;
    let lines: Vec<&str> = log.lines().filter(|line| line.starts_with("github: ")).collect();
    assert_eq!(
        lines,
        [
            "github: the Kitchen's GitHub App token for moyn-dev/kitchen, write access",
            "github: the token is not asked to reach docs. kitchen-setup.toml on the default branch does not name \
             it, and a sibling repository counts only when the default branch's file names it too.",
            "github: it also reaches studio",
        ],
        "{log}"
    );
    // What counts is what is stored, and what a renewal asks about.
    assert_eq!(
        the_box().await?.siblings(),
        app::actions::launch::Siblings::of(&["studio"]).unwrap()
    );

    Ok(())
}

/// With no sibling that both files name, the Launch is one without siblings: the Box stays
/// shared and its token is the one for its own repository.
#[laravel::test(app = live_app)]
async fn siblings_the_default_branch_does_not_name_leave_the_box_shared(app: Application) -> laravel::Result<()> {
    for on_default in [None, Some("[setup]\napt = [\"jq\"]\n"), Some("[github\n")] {
        let http = github_with_a_branch("[github]\nrepositories = [\"studio\", \"docs\"]\n", on_default);
        let processes = sc(&Machines::default(), box_output());
        let job = recorded_launch(JobState::Queued).await?;

        app.job(LaunchBox {
            job: job.clone(),
            token: github_token()?,
            thread: None,
            update_t3: None,
        })
        .await
        .assert_succeeded();

        let job = Job::find_or_fail(job.id).await?;
        assert_eq!(job.state, JobState::Done, "{on_default:?}");
        assert!(!job.launcher_alone, "{on_default:?}");
        assert_eq!(file_reads(&http), ["branch", "default"], "{on_default:?}");
        assert_eq!(mints_sent(&http), [json!([REPOSITORY_ID])], "{on_default:?}");
        http.assert_not_sent(|request| request.url().ends_with("/repos/moyn-dev/studio"));
        assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(BOX_TOKEN));
        let record = the_box().await?;
        assert_eq!(record.github_siblings, None, "{on_default:?}");
        assert!(record.audience().admits_others(), "{on_default:?}");
        let log = stored_log().await?;
        assert!(
            log.contains(
                "github: the token is not asked to reach studio, docs. kitchen-setup.toml on the default branch \
                 does not name them, and a sibling repository counts only when the default branch's file names it \
                 too.\n"
            ),
            "{log}"
        );
        JobLine::query().delete().await?;
        JobPhase::query().delete().await?;
        Job::query().delete().await?;
        BoxRecord::query().delete().await?;
    }

    Ok(())
}

/// A branch whose file names no sibling asks for no sibling, and reads the default branch's file
/// once: that one decides the Box's image (#472), never the branch's.
#[laravel::test(app = live_app)]
async fn a_branch_whose_file_names_no_sibling_reads_the_default_file_once(app: Application) -> laravel::Result<()> {
    let http = github_with_a_branch(
        "[setup]\napt = [\"jq\"]\n",
        Some("[github]\nrepositories = [\"studio\"]\n"),
    );
    let _processes = sc(&Machines::default(), box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert_eq!(file_reads(&http), ["branch", "default"]);
    assert_eq!(mints_sent(&http), [json!([REPOSITORY_ID])]);
    assert_eq!(the_box().await?.github_siblings, None);

    Ok(())
}

/// A repository's Box is launched on the default branch, so its one file is the default
/// branch's and is not read twice.
#[laravel::test(app = live_app)]
async fn a_launch_of_the_default_branch_reads_the_file_once(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(
            "api.github.com/repos/moyn-dev/kitchen/git/ref/heads/main",
            json!({ "ref": "refs/heads/main" }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml*",
            client::response().body("[github]\nrepositories = [\"studio\"]\n"),
        )
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(MINT_PATH, mints_among(KNOWN))
        .prevent_stray_requests();
    // The Launch Project makes no Machine, so the Launch ends there.
    let _processes = process::fake()
        .with(
            "sc ls --json *",
            process::result().output(listing(&Machines::default())),
        )
        .with("sc create *", process::result().exit_code(1))
        .prevent_stray_processes();
    installed(granted()).await?;
    let user = User::factory().create().await?;
    let target = LaunchTarget::from_words("moyn-dev/kitchen".parse()?, "repo", None)?;
    let name = box_name("bob", &target)?;
    create!(BoxRecord {
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
    })
    .await?;
    let job = create!(Job {
        kind: JobKind::Launch,
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await;

    assert_eq!(file_reads(&http), ["branch"]);
    assert_eq!(
        mints_sent(&http),
        [json!([REPOSITORY_ID]), json!([REPOSITORY_ID, STUDIO_ID])],
        "the default branch's own file is enough for a sibling"
    );

    Ok(())
}

/// After a rename GitHub follows the old name to the repository, so two names of the file lead
/// to one id. The mint named that id twice, GitHub's answer named it once, and the Kitchen
/// refused the token as one for another set, at every Launch.
#[laravel::test(app = live_app)]
async fn two_names_for_one_sibling_put_it_into_the_token_once(app: Application) -> laravel::Result<()> {
    let http = github_asked_for(r#""studio-old", "studio", "docs""#, a_writer())
        .with(
            "api.github.com/repos/moyn-dev/studio-old",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(
            "api.github.com/repos/moyn-dev/docs",
            a_repository(DOCS_ID, "moyn-dev/docs", "read"),
        )
        .with(MINT_PATH, mints_among(KNOWN));
    let processes = sc(&Machines::default(), box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert_eq!(
        mints_sent(&http),
        [json!([REPOSITORY_ID]), json!([REPOSITORY_ID, STUDIO_ID])]
    );
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(SET_TOKEN));
    let log = stored_log().await?;
    let lines: Vec<&str> = log.lines().filter(|line| line.starts_with("github: ")).collect();
    assert_eq!(
        lines,
        [
            "github: the Kitchen's GitHub App token for moyn-dev/kitchen, write access",
            "github: it also reaches studio-old",
            "github: studio is the repository that studio-old names too, so the token reaches it once, as studio-old",
            "github: it does not reach docs. For each of them, the launcher has less than write access there or \
             none, or moyn-dev has no such repository. One token has one access for all its repositories.",
        ],
        "{log}"
    );

    Ok(())
}

/// The launcher's access is asked about by name and the token is minted by id. A sibling that
/// is renamed in between, with another repository taking its name, would pass for the one that
/// was asked about: GitHub's answer to the mint names the id under another name, and that
/// token reaches no Box.
#[laravel::test(app = live_app)]
async fn a_sibling_renamed_between_the_check_and_the_mint_stops_the_launch(app: Application) -> laravel::Result<()> {
    let _http = github_asked_for(r#""studio""#, a_writer())
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
        )
        .with(MINT_PATH, |request: &client::Request| {
            let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
            if body["repository_ids"] != json!([REPOSITORY_ID, STUDIO_ID]) {
                return mints_among(KNOWN)(request);
            }
            client::response().status(201).json(json!({
                "token": SET_TOKEN,
                "expires_at": "2099-01-01T00:00:00Z",
                "permissions": body["permissions"],
                "repository_selection": "selected",
                "repositories": [
                    { "id": REPOSITORY_ID, "full_name": "moyn-dev/kitchen" },
                    { "id": STUDIO_ID, "full_name": "moyn-dev/secret-plans" },
                ],
            }))
        });
    let processes = sc(&Machines::default(), box_output());
    let job = recorded_launch(JobState::Queued).await?;

    let attempt = app
        .job(LaunchBox {
            job: job.clone(),
            token: github_token()?,
            thread: None,
            update_t3: None,
        })
        .await;

    attempt.assert_failed();
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Running);
    assert_eq!(handed(&processes, "GH_TOKEN"), None);
    assert_no_machine_was_touched(&processes);
    let log = stored_log().await?;
    assert!(
        log.contains("GitHub minted a token for the id 5001 that is not moyn-dev/studio"),
        "{log}"
    );
    assert!(!log.contains("secret-plans"), "{log}");

    Ok(())
}

/// GitHub's names ignore case, so `Kitchen` in the file of `moyn-dev/kitchen` is the Box's own
/// repository. It is decided by id: the mint names the repository once, and the log says
/// nothing of it.
#[laravel::test(app = live_app)]
async fn the_boxs_own_repository_named_as_a_sibling_in_another_case_is_in_the_token_once(
    app: Application,
) -> laravel::Result<()> {
    let http = github_asked_for(r#""Kitchen""#, a_writer())
        .with("api.github.com/repos/moyn-dev/Kitchen", a_writer())
        .with(MINT_PATH, mints_among(KNOWN));
    let processes = sc(&Machines::default(), box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert_eq!(
        mints_sent(&http),
        [json!([REPOSITORY_ID]), json!([REPOSITORY_ID])],
        "each for the one repository"
    );
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(BOX_TOKEN));
    let log = stored_log().await?;
    assert!(
        !log.contains("it also reaches") && !log.contains("it does not reach"),
        "{log}"
    );

    Ok(())
}

/// The `permissions` of every mint of a Box's token, in order.
fn minted_permissions(http: &client::HttpFake) -> Vec<Value> {
    http.sent()
        .iter()
        .filter(|request| request.url().ends_with("/app/installations/77/access_tokens"))
        .map(|request| {
            let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();
            body["permissions"].clone()
        })
        .collect()
}

#[laravel::test(app = live_app)]
async fn a_file_that_asks_for_packages_stops_the_launch_where_the_app_has_not_granted_them(
    app: Application,
) -> laravel::Result<()> {
    let narrowed = without_packages(granted());
    let _http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            client::response().body("[github]\npackages = \"read\"\n"),
        )
        // Before it refuses, the Kitchen asks GitHub once whether its record of the installation is stale.
        .with(
            "api.github.com/app/installations?*",
            json!([{ "id": 77, "account": { "login": "moyn-dev" }, "repository_selection": "all", "permissions": narrowed, "suspended_at": null }]),
        )
        .prevent_stray_requests();
    installed(narrowed.clone()).await?;
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(
        failure.contains("has not granted packages: read, which a Box needs.")
            && failure.contains("https://github.com/organizations/moyn-dev/settings/installations/77")
            && failure.ends_with("Nothing was created or changed."),
        "{failure}"
    );
    assert_no_machine_was_touched(&processes);
    assert_eq!(the_box().await?.github_packages.as_deref(), Some("read"));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_file_that_says_no_packages_gets_a_token_without_them(app: Application) -> laravel::Result<()> {
    let http = github_with(client::response().body("[github]\npackages = \"none\"\n"));
    installed(granted()).await?;
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    assert_eq!(
        minted_permissions(&http),
        [box_write(), without_packages(box_write())],
        "the default token first, then one without packages in its place"
    );
    assert_eq!(handed(&processes, "GH_TOKEN").as_deref(), Some(BOX_TOKEN));
    assert_eq!(the_box().await?.github_packages.as_deref(), Some("none"));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn without_a_word_a_box_gets_packages_where_granted_and_the_log_says_when_not(
    app: Application,
) -> laravel::Result<()> {
    let http = github_with(client::response().body("[setup]\napt = [\"jq\"]\n"));
    installed(without_packages(granted())).await?;
    let machines = Machines::default();
    let _processes = sc(&machines, box_output());
    let job = recorded_launch(JobState::Queued).await?;

    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Done, "{:?}\n{}", job.failure, stored_log().await?);
    assert_eq!(minted_permissions(&http), [without_packages(box_write())]);
    assert!(stored_log().await?.contains(
        "github: the token reads no container packages: the Kitchen's GitHub App installation on moyn-dev has \
             not granted packages: read"
    ));
    assert_eq!(the_box().await?.github_packages, None);

    Ok(())
}

/// One capture is one Machine's lifetime (#436). A Box whose Machine went (`sc delete` outside
/// the Kitchen) and is launched again before the capture noticed gets a new Machine: the old
/// Machine's capture becomes its archive first, so the new Machine's captures never overwrite it.
#[laravel::test(app = simulated_app)]
async fn a_relaunch_that_creates_a_new_machine_keeps_the_old_machines_capture_as_its_archive(
    app: Application,
) -> laravel::Result<()> {
    let machines = Machines::default();
    let processes = sc(&machines, box_output());
    let signed_in = sign_in_as_bob(&app).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect();
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    let capture = create!(app::models::Archive {
        file: format!("{BOX}-{}-capture-20261216-100000.000.tar.zst", record.id),
        machine: BOX,
        box_id: record.id,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        fingerprint: Some("a".repeat(64)),
    })
    .await?;

    machines.lock().unwrap().clear();
    let signed_in = sign_in_as_bob(&app).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect();

    assert_eq!(ran(&processes, "sc create ").len(), 2);
    let kept = app::models::Archive::find(capture.id).await?.expect("the old capture");
    assert!(
        kept.deleted_at.is_some() && kept.lost,
        "the old Machine's capture is its archive"
    );
    assert_eq!(kept.file, capture.file);
    assert!(app::actions::archives::capture_of(&record).await?.is_none());

    Ok(())
}

/// A Launch stores the Box's Link to and links nothing (ADR-0009, decisions 5 and 14).
#[laravel::test(app = simulated_app)]
async fn a_launch_stores_the_boxs_link_to_and_a_relaunch_without_one_keeps_it(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let processes = process::fake().prevent_stray_processes();
    sign_in_as_bob(&app).await;
    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob");
    let token = SimulatedPerson {
        login: "bob".to_owned(),
        member: true,
        repositories: [("moyn-dev/kitchen".parse()?, RepositoryAccess::Read)].into(),
        issues: [("moyn-dev/kitchen".parse()?, 7)].into(),
        ..SimulatedPerson::default()
    }
    .token()?;
    let target = LaunchTarget::from_words("moyn-dev/kitchen".parse()?, "issues", Some(7))?;
    let launch = |link: Option<LinkChoice>| {
        let (token, bob, target) = (token.clone(), bob.clone(), target.clone());
        async move {
            let checked = launch::check(&token, &bob, target, &Which::First)
                .await?
                .expect("checked");
            let started = launch::start(&bob, &token, &checked, None, link, false)
                .await?
                .expect("started");
            assert!(started.started);
            jobs::end(&started.job, End::done()).await?;
            let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
                .await?
                .expect("the Box");
            Ok::<_, laravel::Error>(record.link_to())
        }
    };
    let workstation = create!(Workstation {
        user_id: bob.id,
        name: "laptop",
        key_hash: SecretHash("a".repeat(64)),
        hostname: "laptop",
        t3_version: "0.1.17",
        source_ip: "100.64.0.1",
        created_at: laravel::now(),
    })
    .await?;
    let chosen = LinkChoice::Workstation(workstation.workstation_id());

    assert_eq!(
        launch(None).await?,
        LinkChoice::Automatic,
        "a new Box starts on Automatic"
    );
    assert_eq!(
        launch(Some(chosen)).await?,
        chosen,
        "a relaunch sets the choice it is given"
    );
    assert_eq!(launch(None).await?, chosen, "a relaunch without one keeps the Box's");
    assert_eq!(launch(Some(LinkChoice::DontLink)).await?, LinkChoice::DontLink);
    assert_eq!(launch(Some(chosen)).await?, chosen);

    workstation.delete().await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    assert_eq!(
        record.link_to(),
        LinkChoice::DontLink,
        "a removed Workstation leaves the Box on Don't link"
    );
    assert_eq!(queue.pushed::<LaunchBox>().len(), 5);
    processes.assert_nothing_ran();

    Ok(())
}
