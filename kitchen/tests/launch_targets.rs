use std::sync::{Arc, Mutex};

use app::actions::github::{self, PullRequest, Repository};
use app::actions::launch::FirstThread;
use app::jobs::LaunchBox;
use app::models::{BoxRecord, Job, JobState};
use laravel::auth::social::Token;
use laravel::http::client;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";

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

/// A Kitchen whose GitHub is not github.com, as on GitHub Enterprise or against the e2e mock.
fn enterprise_app() -> Application {
    kitchen().with_env("GITHUB_URL", "https://github.mock").create()
}

/// bob reads moyn-dev/kitchen, where #7 is an issue, #8 a pull request and #9 a pull request
/// from a fork. He also reads other-org/kitchen, which is not the Launch Project's organization.
async fn sign_in_as_bob(app: &Application) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("read", "moyn-dev/kitchen,other-org/kitchen"),
            ("issues", "moyn-dev/kitchen#7,other-org/kitchen#7"),
            ("pulls", "moyn-dev/kitchen#8,other-org/kitchen#8"),
            ("forks", "moyn-dev/kitchen#9"),
        ])
        .await
}

type Machines = Arc<Mutex<Vec<String>>>;

/// A fake `sc` for the Launch Project in which `create` adds the Machine `name`.
fn sc(name: &str) -> ProcessFake {
    sc_printing(name, "Thread path: /threads/abc\n")
}

/// The same, where the Box prints `thread` before the pairing.
fn sc_printing(name: &str, thread: &str) -> ProcessFake {
    let machines = Machines::default();
    let listed = machines.clone();
    let created = machines;
    let made = name.to_owned();

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let entries: Vec<Value> = listed
                .lock()
                .unwrap()
                .iter()
                .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
                .collect();
            process::result().output(
                json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string(),
            )
        })
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push(made.clone());
            process::result().output("Machine created.\n")
        })
        .with(format!("sc connect -q {PROJECT}/{name} -- true").as_str(), "")
        .with("sc connect -q * tar -x -C *", "")
        .with(
            "sc connect -q *box.sh secrets*",
            format!("== 4. box\n{thread}== 5. pairing\nPairing URL: http://0.0.0.0:3773/pair#token=t\nApp link: t3code://pair?token=t\n"),
        )
        .prevent_stray_processes()
}

async fn launch(app: &Application, path: &str) -> laravel::Result<(Job, BoxRecord)> {
    let signed_in = sign_in_as_bob(app).await;
    let launched = app.post(path).with_cookies_from(&signed_in).await;
    let job = Job::query().first().await?.expect("a job");
    launched.assert_redirect_to(format!("/jobs/{}", job.id));
    let record = BoxRecord::first_where(BoxRecord::machine.eq(&job.machine))
        .await?
        .expect("the Box is recorded");

    Ok((Job::find_or_fail(job.id).await?, record))
}

#[laravel::test(app = simulated_app)]
async fn a_pull_request_launches_a_box_on_its_head_branch(app: Application) -> laravel::Result<()> {
    let processes = sc("bob-kitchen-pr8");
    let signed_in = sign_in_as_bob(&app).await;

    app.get("/moyn-dev/kitchen/pull/8")
        .with_cookies_from(&signed_in)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Launch/Show")
        .equals("target.label", "moyn-dev/kitchen PR #8")
        .equals("target.noun", "pull request")
        .equals("target.github_url", "https://github.com/moyn-dev/kitchen/pull/8")
        .equals("title", "Simulated pull request 8")
        .equals("branch", "simulated/8")
        .equals("refusal", Value::Null)
        .etc();
    processes.assert_nothing_ran();

    let (job, record) = launch(&app, "/moyn-dev/kitchen/pull/8").await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert_eq!(record.machine, "bob-kitchen-pr8");
    assert_eq!(record.kind, "pull");
    assert_eq!(record.number, Some(8));
    assert_eq!(record.branch, "simulated/8");
    assert_eq!(record.title.as_deref(), Some("Simulated pull request 8"));
    processes
        .assert_ran(
            format!("sc create {PROJECT}/bob-kitchen-pr8 --image kitchen-box-latest --port 3773 --nesting --kvm")
                .as_str(),
        )
        .assert_ran_where(|process| process.command().contains("box.sh moyn-dev/kitchen pull 8 - 3773"));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_repository_launches_a_box_on_its_default_branch(app: Application) -> laravel::Result<()> {
    // A repository's Box gets no thread, so it prints no thread path.
    let processes = sc_printing("bob-kitchen", "");
    let signed_in = sign_in_as_bob(&app).await;

    app.get("/moyn-dev/kitchen")
        .with_cookies_from(&signed_in)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Launch/Show")
        .equals("target.label", "moyn-dev/kitchen")
        .equals("target.noun", "repository")
        .equals("target.path", "/moyn-dev/kitchen")
        .equals("title", Value::Null)
        .equals("branch", "main")
        .equals("refusal", Value::Null)
        .etc();

    let (job, record) = launch(&app, "/moyn-dev/kitchen").await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert_eq!(record.machine, "bob-kitchen");
    assert_eq!(record.kind, "repo");
    assert_eq!(record.number, None);
    assert_eq!(record.branch, "main");
    assert_eq!(record.title, None);
    // `repo` and no number: box.sh stays on the default branch and starts no thread.
    processes.assert_ran_where(|process| process.command().contains("box.sh moyn-dev/kitchen repo - - 3773"));

    app.get("/")
        .with_cookies_from(&sign_in_as_bob(&app).await)
        .await
        .assert_inertia()
        .equals("boxes.0.machine", "bob-kitchen")
        .equals("boxes.0.target.path", "/moyn-dev/kitchen")
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_issue_launches_a_box_on_its_issue_branch(app: Application) -> laravel::Result<()> {
    let processes = sc("bob-kitchen-7");

    let (job, record) = launch(&app, "/moyn-dev/kitchen/issues/7").await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);

    assert_eq!(
        (record.machine.as_str(), record.kind.as_str()),
        ("bob-kitchen-7", "issues")
    );
    assert_eq!(record.branch, "issues/7");
    assert_eq!(record.title.as_deref(), Some("Simulated issue 7"));
    processes.assert_ran_where(|process| process.command().contains("box.sh moyn-dev/kitchen issues 7 - 3773"));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_pull_request_from_a_fork_is_refused_before_any_machine(app: Application) {
    let processes = process::fake().prevent_stray_processes();
    let signed_in = sign_in_as_bob(&app).await;
    let refusal = "moyn-dev/kitchen PR #9 is from a fork. A Box can push only to a branch of the repository itself, so the Kitchen launches no Box for it.";

    app.get("/moyn-dev/kitchen/pull/9")
        .with_cookies_from(&signed_in)
        .await
        .assert_status(422)
        .assert_inertia()
        .component("Launch/Show")
        .equals("refusal", refusal)
        .etc();
    app.post("/moyn-dev/kitchen/pull/9")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/moyn-dev/kitchen/pull/9")
        .assert_session_has("status", refusal);

    processes.assert_nothing_ran();
    app.assert_database_count("boxes", 0).await;
    app.assert_database_count("box_jobs", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_pull_request_that_does_not_exist_is_not_found(app: Application) {
    let processes = process::fake().prevent_stray_processes();
    let signed_in = sign_in_as_bob(&app).await;

    // #7 is an issue, not a pull request.
    for number in [99, 7] {
        let path = format!("/moyn-dev/kitchen/pull/{number}");
        app.get(&path)
            .with_cookies_from(&signed_in)
            .await
            .assert_not_found()
            .assert_inertia()
            .equals(
                "refusal",
                format!("moyn-dev/kitchen PR #{number} does not exist on GitHub."),
            )
            .etc();
        app.post(&path)
            .with_cookies_from(&signed_in)
            .await
            .assert_redirect_to(&path);
    }

    processes.assert_nothing_ran();
    app.assert_database_count("box_jobs", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn an_issue_number_that_is_a_pull_request_leads_to_the_pull_request(app: Application) {
    let processes = process::fake().prevent_stray_processes();
    let signed_in = sign_in_as_bob(&app).await;

    app.get("/moyn-dev/kitchen/issues/8")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/moyn-dev/kitchen/pull/8");
    app.post("/moyn-dev/kitchen/issues/8")
        .with_cookies_from(&signed_in)
        .await
        .assert_status(303)
        .assert_redirect_to("/moyn-dev/kitchen/pull/8");
    // A fork's number goes to its pull request's page, which refuses it.
    app.get("/moyn-dev/kitchen/issues/9")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/moyn-dev/kitchen/pull/9");

    processes.assert_nothing_ran();
    app.assert_database_count("box_jobs", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_bare_issue_number_goes_to_the_issue(app: Application) {
    let signed_in = sign_in_as_bob(&app).await;

    app.get("/moyn-dev/kitchen/7")
        .await
        .assert_status(308)
        .assert_redirect_to("/moyn-dev/kitchen/issues/7");
    app.post("/moyn-dev/kitchen/7")
        .with_cookies_from(&signed_in)
        .await
        .assert_status(308)
        .assert_redirect_to("/moyn-dev/kitchen/issues/7");

    for path in [
        "/other-org/kitchen/7",
        "/moyn-dev/kitchen/0",
        "/moyn-dev/kitchen/x7",
        "/a/b/c/d/e",
    ] {
        app.get(path).with_cookies_from(&signed_in).await.assert_not_found();
    }
}

#[laravel::test(app = simulated_app)]
async fn a_repository_outside_the_organization_is_not_found_on_every_route(app: Application) {
    let processes = process::fake().prevent_stray_processes();
    let signed_in = sign_in_as_bob(&app).await;

    for path in [
        "/other-org/kitchen",
        "/other-org/kitchen/issues/7",
        "/other-org/kitchen/pull/8",
        "/other-org/kitchen/7",
    ] {
        app.get(path).with_cookies_from(&signed_in).await.assert_not_found();
        app.post(path).with_cookies_from(&signed_in).await.assert_not_found();
    }
    for pasted in [
        "https://github.com/other-org/kitchen/pull/8",
        "other-org/kitchen#7",
        "other-org/kitchen",
    ] {
        app.get(format!("/go?url={}", encode(pasted)))
            .with_cookies_from(&signed_in)
            .await
            .assert_not_found();
    }

    processes.assert_nothing_ran();
    app.assert_database_count("boxes", 0).await;
}

#[laravel::test(app = simulated_app)]
async fn a_repository_the_person_cannot_read_is_not_found(app: Application) {
    let signed_in = sign_in_as_bob(&app).await;

    for path in ["/moyn-dev/secret", "/moyn-dev/secret/pull/8"] {
        app.get(path).with_cookies_from(&signed_in).await.assert_not_found();
    }
}

#[laravel::test(app = simulated_app)]
async fn a_guest_is_sent_to_sign_in_from_every_launch_page(app: Application) {
    for path in ["/moyn-dev/kitchen", "/moyn-dev/kitchen/pull/8"] {
        app.get(path).await.assert_redirect_to("/");
        app.post(path).await.assert_redirect_to("/");
    }
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[laravel::test(app = simulated_app)]
async fn pasted_urls_references_and_markdown_links_lead_to_their_launch_page(app: Application) {
    let accepted = [
        (
            "https://github.com/moyn-dev/kitchen/issues/7",
            "/moyn-dev/kitchen/issues/7",
        ),
        (
            "https://github.com/moyn-dev/kitchen/issues/7#issuecomment-1",
            "/moyn-dev/kitchen/issues/7",
        ),
        (
            "https://github.com/moyn-dev/kitchen/issues/7?q=1",
            "/moyn-dev/kitchen/issues/7",
        ),
        (
            "HTTPS://GitHub.com/moyn-dev/kitchen/issues/7",
            "/moyn-dev/kitchen/issues/7",
        ),
        ("https://github.com/moyn-dev/kitchen/pull/8", "/moyn-dev/kitchen/pull/8"),
        (
            "https://github.com/moyn-dev/kitchen/pull/8/files",
            "/moyn-dev/kitchen/pull/8",
        ),
        (
            "http://www.github.com/moyn-dev/kitchen/pull/8",
            "/moyn-dev/kitchen/pull/8",
        ),
        ("github.com/moyn-dev/kitchen/issues/7", "/moyn-dev/kitchen/issues/7"),
        ("https://github.com/moyn-dev/kitchen", "/moyn-dev/kitchen"),
        ("https://github.com/moyn-dev/kitchen/", "/moyn-dev/kitchen"),
        ("https://github.com/moyn-dev/kitchen.git", "/moyn-dev/kitchen"),
        ("https://github.com/moyn-dev/kitchen/tree/main", "/moyn-dev/kitchen"),
        ("moyn-dev/kitchen#7", "/moyn-dev/kitchen/issues/7"),
        ("moyn-dev/kitchen#8", "/moyn-dev/kitchen/issues/8"),
        ("moyn-dev/kitchen", "/moyn-dev/kitchen"),
        ("kitchen#7", "/moyn-dev/kitchen/issues/7"),
        ("kitchen", "/moyn-dev/kitchen"),
        ("  moyn-dev/kitchen#7\n", "/moyn-dev/kitchen/issues/7"),
        (
            "[moyn-dev/kitchen#8](https://github.com/moyn-dev/kitchen/pull/8)",
            "/moyn-dev/kitchen/pull/8",
        ),
        ("[the issue](moyn-dev/kitchen#7)", "/moyn-dev/kitchen/issues/7"),
        ("https://github.com/moyn-dev/kitchen/issues/new", "/moyn-dev/kitchen"),
        ("https://github.com/moyn-dev/kitchen/issues/", "/moyn-dev/kitchen"),
        (
            "https://github.com/moyn-dev/kitchen/pull/8.diff",
            "/moyn-dev/kitchen/pull/8",
        ),
        (
            "https://github.com:443/moyn-dev/kitchen/issues/7",
            "/moyn-dev/kitchen/issues/7",
        ),
        ("https://someone@github.com/moyn-dev/kitchen", "/moyn-dev/kitchen"),
    ];
    for (pasted, path) in accepted {
        app.get(format!("/go?url={}", encode(pasted)))
            .await
            .assert_status(303)
            .assert_redirect_to(path);
    }
}

#[laravel::test(app = simulated_app)]
async fn anything_else_pasted_is_a_clear_error(app: Application) {
    let unrecognized = "This is not a GitHub URL or reference of a repository, an issue or a pull request.";
    let other_host = "This URL is not on github.com, the GitHub this Kitchen uses.";
    let refused = [
        (
            "",
            "Paste the GitHub URL of a repository, an issue or a pull request, or a reference such as owner/repo#12.",
        ),
        (
            "   ",
            "Paste the GitHub URL of a repository, an issue or a pull request, or a reference such as owner/repo#12.",
        ),
        ("hello world", unrecognized),
        ("https://github.com/moyn-dev", unrecognized),
        ("https://github.com/", unrecognized),
        ("https://github.com/moyn-dev/kitchen/pull/0", unrecognized),
        ("moyn-dev/kitchen#x", unrecognized),
        ("moyn-dev/kitchen#0", unrecognized),
        ("moyn-dev/kitchen#-1", unrecognized),
        ("a/b/c", unrecognized),
        ("ftp://github.com/moyn-dev/kitchen", unrecognized),
        ("[moyn-dev/kitchen#7](not a url)", unrecognized),
        ("<script>", unrecognized),
        ("https://gitlab.com/moyn-dev/kitchen/issues/7", other_host),
        ("https://github.mock/moyn-dev/kitchen/pull/8", other_host),
        ("gitlab.com/moyn-dev/kitchen", other_host),
    ];
    for (pasted, error) in refused {
        app.get(format!("/go?url={}", encode(pasted)))
            .await
            .assert_status(400)
            .assert_inertia()
            .component("Go/Show")
            .equals("error", error)
            .etc();
    }
    app.get("/go")
        .await
        .assert_status(400)
        .assert_inertia()
        .component("Go/Show")
        .etc();
}

#[laravel::test(app = enterprise_app)]
async fn a_pasted_url_must_be_on_the_configured_github(app: Application) {
    app.get(format!(
        "/go?url={}",
        encode("https://github.mock/moyn-dev/kitchen/pull/8")
    ))
    .await
    .assert_status(303)
    .assert_redirect_to("/moyn-dev/kitchen/pull/8");
    app.get(format!(
        "/go?url={}",
        encode("https://github.com/moyn-dev/kitchen/pull/8")
    ))
    .await
    .assert_status(400)
    .assert_inertia()
    .equals("error", "This URL is not on github.mock, the GitHub this Kitchen uses.")
    .etc();

    let signed_in = sign_in_as_bob(&app).await;
    app.get("/moyn-dev/kitchen/pull/8")
        .with_cookies_from(&signed_in)
        .await
        .assert_inertia()
        .equals("target.github_url", "https://github.mock/moyn-dev/kitchen/pull/8")
        .etc();
}

#[laravel::test]
async fn the_page_assets_are_not_hidden_by_the_launch_routes(_app: Application) -> laravel::Result<()> {
    let config = laravel::config();
    let file = config.app.public_path("build/assets/kitchen-route-probe.js");
    std::fs::create_dir_all(file.parent().expect("a directory"))?;
    std::fs::write(&file, "probe")?;

    let served = _app.get("/build/assets/kitchen-route-probe.js").await;
    std::fs::remove_file(&file)?;
    served.assert_ok().assert_see("probe");

    Ok(())
}

fn live_token() -> Token {
    Token {
        access: "ghu_bob".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    }
}

fn kitchen_repository() -> Repository {
    "moyn-dev/kitchen".parse().unwrap()
}

#[laravel::test]
async fn github_says_which_pull_requests_are_from_a_fork(_app: Application) -> laravel::Result<()> {
    let cases = [
        (json!({ "full_name": "Moyn-Dev/Kitchen" }), false),
        (json!({ "full_name": "someone/kitchen" }), true),
        // The fork was deleted.
        (Value::Null, true),
    ];
    for (head_repository, from_fork) in cases {
        let http = client::fake()
            .with(
                "api.github.com/repos/moyn-dev/kitchen/pulls/8",
                json!({ "title": "Better", "head": { "ref": "feature/better", "repo": head_repository } }),
            )
            .prevent_stray_requests();

        assert_eq!(
            github::pull_request(&live_token(), &kitchen_repository(), 8).await?,
            Some(PullRequest {
                title: "Better".to_owned(),
                head_branch: "feature/better".to_owned(),
                from_fork,
            })
        );
        http.assert_sent(|request| request.has_header("authorization", "Bearer ghu_bob"));
    }

    let _http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/99", 404)
        .prevent_stray_requests();
    assert_eq!(
        github::pull_request(&live_token(), &kitchen_repository(), 99).await?,
        None
    );

    Ok(())
}

#[laravel::test]
async fn github_names_the_default_branch(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            json!({ "full_name": "moyn-dev/kitchen", "default_branch": "trunk" }),
        )
        .prevent_stray_requests();

    assert_eq!(
        github::default_branch(&live_token(), &kitchen_repository()).await?,
        Some("trunk".to_owned())
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_repository_and_a_pull_request_that_come_to_one_box_name_do_not_share_it(
    app: Application,
) -> laravel::Result<()> {
    let _processes = sc("bob-kitchen-pr8");
    launch(&app, "/moyn-dev/kitchen/pull/8").await?;

    let signed_in = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("read", "moyn-dev/kitchen-pr8"),
        ])
        .await;
    app.post("/moyn-dev/kitchen-pr8")
        .with_cookies_from(&signed_in)
        .await
        .assert_redirect_to("/moyn-dev/kitchen-pr8")
        .assert_session_where("status", |status: String| status.contains("is taken by another Box"));

    app.assert_database_count("boxes", 1).await;
    app.assert_database_count("box_jobs", 1).await;

    Ok(())
}

#[laravel::test]
async fn a_renamed_repository_s_own_pull_request_is_no_fork(_app: Application) -> laravel::Result<()> {
    // GitHub follows the old name to the renamed repository and answers with its new name.
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/old-kitchen/pulls/8",
            json!({
                "title": "Better",
                "head": { "ref": "feature/better", "repo": { "full_name": "moyn-dev/kitchen" } },
                "base": { "ref": "main", "repo": { "full_name": "moyn-dev/kitchen" } },
            }),
        )
        .prevent_stray_requests();

    let pull = github::pull_request(&live_token(), &"moyn-dev/old-kitchen".parse()?, 8).await?;

    assert_eq!(pull.map(|pull| pull.from_fork), Some(false));

    Ok(())
}

#[laravel::test]
async fn a_head_branch_with_url_characters_is_asked_for_by_its_whole_name(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/*", 200)
        .prevent_stray_requests();

    assert!(github::branch_exists(&live_token(), &kitchen_repository(), "fix/#12 100%?").await?);
    http.assert_sent(|request| {
        request.url() == "https://api.github.com/repos/moyn-dev/kitchen/git/ref/heads/fix/%2312%20100%25%3F"
    });

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launch_page_hands_the_launch_the_launchers_first_thread(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _processes = sc("bob-kitchen").prevent_stray_processes();
    let signed_in = sign_in_as_bob(&app).await;

    app.post("/moyn-dev/kitchen")
        .with_cookies_from(&signed_in)
        .json(json!({ "message": "Map the routes", "title": "", "model": "" }))
        .await
        .assert_redirect();
    let threads: Vec<_> = queue
        .pushed::<LaunchBox>()
        .iter()
        .map(|pushed| pushed.job().thread.clone())
        .collect();
    assert_eq!(threads, vec![FirstThread::given(Some("Map the routes"), None, None)]);

    Ok(())
}
