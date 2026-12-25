//! The `pull-refresh` tick (#554): pull request status of running Boxes, asked of GitHub in the
//! background with each launcher's own token, so the Warnings count shows a failing pull request
//! with no page open.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use app::actions::github::RepositoryAccess;
use app::actions::pull_refresh::{self, Outcome};
use app::actions::{pull_status, visibility};
use app::models::{BoxRecord, User};
use laravel::cache;
use laravel::http::client::{self, Request};
use laravel::model::{create, update};
use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
            ("KITCHEN_PULL_REFRESH", "true"),
        ])
        .create()
}

/// A Kitchen with a real GitHub client, in app mode: a launcher's token is their newest sign-in's.
const LIVE: [(&str, &str); 7] = [
    ("APP_URL", "https://kitchen.example.dev"),
    ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
    ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
    ("KITCHEN_GITHUB_ORG", "moyn-dev"),
    ("KITCHEN_SC_BIN", "sc"),
    ("KITCHEN_LAUNCH_PROJECT", PROJECT),
    ("KITCHEN_PULL_REFRESH", "true"),
];

fn live_app() -> Application {
    app::testing::configure().with_envs(LIVE).create()
}

fn switched_off_app() -> Application {
    app::testing::configure()
        .with_envs(LIVE)
        .with_env("KITCHEN_PULL_REFRESH", "false")
        .create()
}

/// `login` signs in to simulated GitHub, writing to `moyn-dev/kitchen`, where pull request 12
/// fails its checks. Each test signs in people of its own: the newest sign-in's token is kept in
/// the process, which the tests share.
async fn simulated_sign_in(app: &Application, login: &str, failing: &str) -> TestResponse {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            ("write", "moyn-dev/kitchen"),
            ("failing", failing),
        ])
        .await
}

async fn boxed(login: &str, machine: &str, kind: &str, number: u64, branch: &str) -> laravel::Result<BoxRecord> {
    let user = User::first_where(User::login.eq(login)).await?.expect("a person");
    create!(BoxRecord {
        machine: machine,
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: kind,
        number: number,
        branch: branch,
        title: format!("Recorded title {number}"),
        launched_at: laravel::now(),
    })
    .await?;

    Ok(BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .expect("recorded"))
}

/// `sc ls` lists these Machines as running and every other one as stopped, and the listing is
/// kept, as the `t3-attention` tick keeps it.
async fn listed(running: &[&str], stopped: &[&str]) -> ProcessFake {
    let entries: Vec<Value> = running
        .iter()
        .map(|name| (name, "running"))
        .chain(stopped.iter().map(|name| (name, "stopped")))
        .map(|(name, state)| json!({ "name": name, "kind": "machine", "state": state, "privateIP": "10.0.0.5" }))
        .collect();
    let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] });
    let processes = process::fake()
        .with("sc ls --json *", listing.to_string())
        .prevent_stray_processes();
    let _ = app::actions::sc::machines().await;

    processes
}

async fn status_of(machine: &str) -> laravel::Result<Option<pull_status::BoxStatus>> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .expect("recorded");

    pull_status::cached(&record).await
}

async fn warnings_count(app: &Application, browser: &TestResponse) -> Value {
    app.get("/warnings/count").with_cookies_from(browser).await.json()["count"].clone()
}

#[laravel::test(app = simulated_app)]
async fn the_tick_refreshes_a_stale_running_box_and_the_warnings_count_shows_its_failing_pull_request(
    app: Application,
) -> laravel::Result<()> {
    let ann = simulated_sign_in(&app, "ann-refresh", "moyn-dev/kitchen#12").await;
    boxed("ann-refresh", "ann-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["ann-kitchen-12"], &[]).await;

    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &ann).await, 0, "no status, no warning");

    app.tick("pull-refresh").await?;
    let status = status_of("ann-kitchen-12").await?.expect("the tick kept a status");
    let pull = status.pull.expect("pull request 12");
    assert_eq!(pull.checks, pull_status::Checks::Failing);
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &ann).await, 1);

    Ok(())
}

#[laravel::test(app = switched_off_app)]
async fn switched_off_the_tick_asks_github_nothing(app: Application) -> laravel::Result<()> {
    let http = github_with_pull_21();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;

    app.tick("pull-refresh").await?;

    http.assert_not_sent(|request| request.url().contains("/repos/"));
    assert!(status_of("alice-kitchen-7").await?.is_none());

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_launcher_without_a_token_of_their_own_is_skipped(app: Application) -> laravel::Result<()> {
    let http = github_with_pull_21();
    // Someone who never signed in to this process: no token, so their Box keeps its age.
    create!(User::factory() {
        github_id: 990_554_u64,
        login: "tokenless",
    })
    .await?;
    boxed("tokenless", "tokenless-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["tokenless-kitchen-7"], &[]).await;

    app.tick("pull-refresh").await?;

    http.assert_not_sent(|request| request.url().contains("/repos/"));
    assert!(status_of("tokenless-kitchen-7").await?.is_none());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn only_running_boxes_are_asked_about_and_each_with_its_own_launchers_token(
    app: Application,
) -> laravel::Result<()> {
    simulated_sign_in(&app, "bo-refresh", "moyn-dev/kitchen#12").await;
    boxed("bo-refresh", "bo-kitchen-12", "pull", 12, "simulated/12").await?;
    boxed("bo-refresh", "bo-kitchen-13", "pull", 13, "simulated/13").await?;
    // Cy launched a Box too and has no token in this process: Bo's never asks for it.
    create!(User::factory() {
        github_id: 990_555_u64,
        login: "cy-refresh",
    })
    .await?;
    boxed("cy-refresh", "cy-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["bo-kitchen-12", "cy-kitchen-12"], &["bo-kitchen-13"]).await;

    app.tick("pull-refresh").await?;

    assert!(status_of("bo-kitchen-12").await?.is_some());
    assert!(status_of("bo-kitchen-13").await?.is_none(), "a stopped Box");
    assert!(status_of("cy-kitchen-12").await?.is_none(), "another launcher's Box");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_pass_asks_about_eight_boxes_and_two_of_one_launcher(app: Application) -> laravel::Result<()> {
    let mut machines = Vec::new();
    for person in ["pa", "pb", "pc", "pd", "pe"] {
        let login = format!("{person}-refresh");
        simulated_sign_in(&app, &login, "").await;
        let count = if person == "pa" { 3 } else { 2 };
        for number in 1..=count {
            let machine = format!("{person}-kitchen-{number}");
            boxed(&login, &machine, "pull", 12, "simulated/12").await?;
            machines.push(machine);
        }
    }
    let running: Vec<&str> = machines.iter().map(String::as_str).collect();
    let _processes = listed(&running, &[]).await;

    app.tick("pull-refresh").await?;

    let mut kept = Vec::new();
    for machine in &machines {
        if status_of(machine).await?.is_some() {
            kept.push(machine.as_str());
        }
    }
    assert_eq!(kept.len(), 8, "{kept:?}");
    assert!(!kept.contains(&"pa-kitchen-3"), "two of one launcher: {kept:?}");

    // The next pass asks about the rest; those it asked about are not stale yet.
    app.tick("pull-refresh").await?;
    for machine in &machines {
        assert!(status_of(machine).await?.is_some(), "{machine}");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_relaunched_or_a_token_changed_during_the_asks_keeps_nothing(app: Application) -> laravel::Result<()> {
    simulated_sign_in(&app, "di-refresh", "moyn-dev/kitchen#12").await;
    let relaunched = boxed("di-refresh", "di-kitchen-12", "pull", 12, "simulated/12").await?;
    simulated_sign_in(&app, "ed-refresh", "moyn-dev/kitchen#12").await;
    boxed("ed-refresh", "ed-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["di-kitchen-12", "ed-kitchen-12"], &[]).await;

    let asked = pull_refresh::ask().await?;
    assert_eq!(asked.len(), 2);
    // Di's Box is launched again, and Ed signs in again with another token, while GitHub answers.
    update!(BoxRecord::query().filter(BoxRecord::id.eq(relaunched.id)) {
        launched_at: Timestamp::from(laravel::now()) + 1.seconds(),
    })
    .await?;
    simulated_sign_in(&app, "ed-refresh", "").await;
    for asked in asked {
        assert!(!asked.publish().await?, "nothing is kept");
    }

    assert!(status_of("di-kitchen-12").await?.is_none());
    assert!(status_of("ed-kitchen-12").await?.is_none());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_refusal_is_stored_and_hides_the_launchers_github_fields(app: Application) -> laravel::Result<()> {
    let fay = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "fay-refresh"),
            ("read", "moyn-dev/secret"),
        ])
        .await;
    let record = boxed("fay-refresh", "fay-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["fay-kitchen-12"], &[]).await;

    let asked = pull_refresh::ask().await?;
    assert!(matches!(asked[0].outcome(), Outcome::Refused));
    for asked in asked {
        asked.publish().await?;
    }

    let stored = visibility::stored(record.user_id, &record.target()?.repository)
        .await?
        .expect("an answer");
    assert!(stored.refuses());
    assert!(status_of("fay-kitchen-12").await?.is_none());
    app.get("/boxes/fay-kitchen-12/status")
        .with_cookies_from(&fay)
        .await
        .assert_json(json!({ "pull": null, "title": null, "github_hidden": true, "github_refused": true }));

    Ok(())
}

// GitHub itself, with the request fake.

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

/// GitHub's answer with `body`, saying, as GitHub does on every answer, how much of the token's
/// hourly rate limit is left: plenty.
fn answer(body: Value) -> client::FakeResponse {
    plenty(client::response()).json(body)
}

fn plenty(response: client::FakeResponse) -> client::FakeResponse {
    response
        .header("x-ratelimit-limit", "5000")
        .header("x-ratelimit-remaining", "4999")
}

trait WithGitHub {
    fn with_github(self) -> Self;
}

impl WithGitHub for client::HttpFake {
    fn with_github(self) -> Self {
        let pull = json!({
            "number": 21,
            "html_url": "https://github.com/moyn-dev/kitchen/pull/21",
            "title": "Fix the kitchen",
            "draft": false,
            "state": "open",
            "merged_at": null,
            "mergeable": true,
            "mergeable_state": "clean",
            "head": { "sha": "abc123", "label": "moyn-dev:issues/7" },
            "updated_at": "2026-12-15T10:00:00Z",
        });
        self.with(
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
            "api.github.com/repos/moyn-dev/kitchen/issues/7",
            answer(json!({ "title": "The live title", "state": "open" })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*head=moyn-dev%3Aissues%2F7*",
            answer(json!([pull])),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*per_page=100*",
            answer(json!([pull])),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/21/reviews?*",
            answer(json!([])),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/21", answer(pull.clone()))
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            answer(json!({ "permissions": { "pull": true, "push": true } })),
        )
        .prevent_stray_requests()
    }
}

const PASS: u8 = 0;
const FAIL: u8 = 1;
const REFUSED: u8 = 2;

/// GitHub as Alice meets it: pull request 21 was opened from `issues/7` of `moyn-dev/kitchen`. Its
/// commit statuses pass and its check runs fail.
fn github_with_pull_21() -> client::HttpFake {
    github_with_sources(Arc::new(AtomicU8::new(PASS)), Arc::new(AtomicU8::new(FAIL)))
}

/// [`github_with_pull_21`], pull request 21's commit statuses and check runs each passing,
/// failing or refused to Alice's token as `statuses` and `runs` say.
fn github_with_sources(statuses: Arc<AtomicU8>, runs: Arc<AtomicU8>) -> client::HttpFake {
    client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/status?*",
            move |_: &Request| match statuses.load(Ordering::SeqCst) {
                REFUSED => plenty(client::response().status(404)),
                state => answer(json!({
                    "statuses": [{ "state": if state == FAIL { "failure" } else { "success" } }],
                })),
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/check-runs?*",
            move |_: &Request| match runs.load(Ordering::SeqCst) {
                REFUSED => plenty(client::response().status(403))
                    .json(json!({ "message": "Resource not accessible by integration" })),
                state => answer(json!({
                    "check_runs": [{
                        "status": "completed",
                        "conclusion": if state == FAIL { "failure" } else { "success" },
                    }],
                })),
            },
        )
        .with_github()
}

fn sent_to_repos(http: &client::HttpFake) -> usize {
    http.sent()
        .iter()
        .filter(|request| request.url().contains("/repos/"))
        .count()
}

/// Review 3, blocker 3: Alice's Box of issue 7 and her Box of pull request 21 both name pull
/// request 21. Between their reads in one pass, a push moves it from `abc123` to `def456`, whose
/// checks fail. Each Box asks its own questions: the pull request's Box holds the new commit,
/// never the answer the issue's Box was given earlier in the pass.
#[laravel::test(app = live_app)]
async fn each_box_of_a_pass_asks_its_own_questions(app: Application) -> laravel::Result<()> {
    let asked = Arc::new(AtomicU8::new(0));
    let counted = asked.clone();
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/21",
            move |_: &Request| match counted.fetch_add(1, Ordering::SeqCst) {
                0 => answer(pull_json(21, "issues/7", "abc123")),
                _ => answer(pull_json(21, "issues/7", "def456")),
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/def456/status?*",
            answer(json!({ "statuses": [{ "state": "failure" }] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/def456/check-runs?*",
            answer(json!({ "check_runs": [] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/status?*",
            answer(json!({ "statuses": [{ "state": "success" }] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/check-runs?*",
            answer(json!({ "check_runs": [] })),
        )
        .with_github();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    boxed("alice", "alice-kitchen-21", "pull", 21, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7", "alice-kitchen-21"], &[]).await;

    app.tick("pull-refresh").await?;

    let issue = status_of("alice-kitchen-7").await?.expect("kept").pull.expect("21");
    assert_eq!(issue.head_sha, "abc123", "read first");
    let pull = status_of("alice-kitchen-21").await?.expect("kept").pull.expect("21");
    assert_eq!(pull.head_sha, "def456", "its own read, after the push");
    assert_eq!(pull.checks, pull_status::Checks::Failing);
    assert_eq!(asked.load(Ordering::SeqCst), 2, "once for each Box");

    Ok(())
}

fn pull_json(number: u64, branch: &str, sha: &str) -> Value {
    json!({
        "number": number,
        "html_url": format!("https://github.com/moyn-dev/kitchen/pull/{number}"),
        "title": format!("Part {number}"),
        "draft": false,
        "state": "open",
        "merged_at": null,
        "mergeable": true,
        "mergeable_state": "clean",
        "head": { "sha": sha, "label": format!("moyn-dev:{branch}") },
        "updated_at": "2026-12-15T10:00:00Z",
    })
}

/// The tick reads checks GitHub refuses a token as the card reads them: none. With the stock
/// Kitchen App, whose user tokens may read neither `checks` nor `statuses`, a private
/// repository's pull request then shows `checks: none`, from the card and from the tick alike,
/// and no failing-check warning opens (#554).
#[laravel::test(app = live_app)]
async fn checks_github_refuses_read_as_the_cards_read_them(app: Application) -> laravel::Result<()> {
    let statuses = Arc::new(AtomicU8::new(REFUSED));
    let runs = Arc::new(AtomicU8::new(REFUSED));
    let _http = github_with_sources(statuses.clone(), runs.clone());
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    let card = support::answered(&app, &alice, "/boxes/alice-kitchen-7/status")
        .await
        .json();
    assert_eq!(card["pull"]["checks"], "none");

    app.travel(11.minutes());
    app.tick("pull-refresh").await?;
    let ticked = status_of("alice-kitchen-7").await?.expect("kept");
    let unread = |pulls: Vec<pull_status::PullStatus>| -> Vec<pull_status::PullStatus> {
        pulls
            .into_iter()
            .map(|pull| pull_status::PullStatus { read_at: None, ..pull })
            .collect()
    };
    let card_pulls: Vec<pull_status::PullStatus> = serde_json::from_value(card["pulls"].clone())?;
    assert_eq!(
        unread(ticked.pulls),
        unread(card_pulls),
        "the card's read, as the tick reads it"
    );
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 0);

    // The check runs alone become readable, and fail: both read them so.
    runs.store(FAIL, Ordering::SeqCst);
    app.travel(11.minutes());
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1);

    Ok(())
}

/// GitHub's rate limit stops the launcher's asks until its reset; without a reset, for a minute.
#[laravel::test(app = live_app)]
async fn a_rate_limit_waits_for_its_reset_or_a_minute(app: Application) -> laravel::Result<()> {
    let reset = Timestamp::from(laravel::now()).as_second() + 600;
    let limited = Arc::new(AtomicBool::new(true));
    let with_reset = Arc::new(AtomicBool::new(true));
    let (answer, header) = (limited.clone(), with_reset.clone());
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", move |_: &Request| {
            match (answer.load(Ordering::SeqCst), header.load(Ordering::SeqCst)) {
                (true, true) => client::response()
                    .status(403)
                    .header("x-ratelimit-remaining", "0")
                    .header("x-ratelimit-reset", &reset.to_string()),
                (true, false) => client::response().status(429),
                (false, _) => client::response().json(json!({ "permissions": { "pull": true } })),
            }
        })
        .with("api.github.com/repos/moyn-dev/kitchen/*", 404)
        .with_github();
    alice_through_github(&app).await;
    for number in 1..=3 {
        boxed("alice", &format!("alice-kitchen-{number}"), "pull", 30 + number, "fix").await?;
    }
    let _processes = listed(&["alice-kitchen-1", "alice-kitchen-2", "alice-kitchen-3"], &[]).await;

    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1, "the first ask is limited and the pass stops");
    app.travel(9.minutes());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1, "nothing before the reset");
    app.travel(2.minutes());
    with_reset.store(false, Ordering::SeqCst);
    app.tick("pull-refresh").await?;
    assert_eq!(
        sent_to_repos(&http),
        2,
        "after the reset, limited again, without a reset"
    );
    app.travel(30.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 2, "within the minute");
    limited.store(false, Ordering::SeqCst);
    app.travel(31.seconds());
    app.tick("pull-refresh").await?;
    assert!(sent_to_repos(&http) > 2, "after the minute");

    Ok(())
}

/// A server error waits a minute, and each one after it twice as long.
#[laravel::test(app = live_app)]
async fn server_errors_double_the_wait(app: Application) -> laravel::Result<()> {
    let http = client::fake().with("api.github.com/repos/*", 502).with_github();
    alice_through_github(&app).await;
    for number in 1..=3 {
        boxed("alice", &format!("alice-kitchen-{number}"), "pull", 30 + number, "fix").await?;
    }
    let _processes = listed(&["alice-kitchen-1", "alice-kitchen-2", "alice-kitchen-3"], &[]).await;

    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1);
    app.travel(59.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1, "within the first minute");
    app.travel(2.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 2, "after it, and failing again");
    app.travel(61.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 2, "the second wait is two minutes");
    app.travel(60.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 3);

    Ok(())
}

/// A token GitHub answers `401` to is never used again.
#[laravel::test(app = live_app)]
async fn a_token_github_rejects_is_not_used_again(app: Application) -> laravel::Result<()> {
    let http = client::fake().with("api.github.com/repos/*", 401).with_github();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-1", "pull", 31, "fix").await?;
    boxed("alice", "alice-kitchen-2", "pull", 32, "fix").await?;
    let _processes = listed(&["alice-kitchen-1", "alice-kitchen-2"], &[]).await;

    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1);
    app.travel(1.hours());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1);

    Ok(())
}

// Review 1 of PR #600.

async fn refuse(record: &BoxRecord) -> laravel::Result<()> {
    visibility::store(
        record.user_id,
        &record.target()?.repository,
        RepositoryAccess::None,
        Timestamp::from(laravel::now()),
    )
    .await?;
    Ok(())
}

/// Blocker 1: a card stores a refusal while the tick asks. The tick's allow, asked before it,
/// does not replace it, and the tick keeps no status: the card shows nothing of GitHub.
#[laravel::test(app = simulated_app)]
async fn a_refusal_stored_while_the_tick_asked_stands(app: Application) -> laravel::Result<()> {
    let gil = simulated_sign_in(&app, "gil-refresh", "moyn-dev/kitchen#12").await;
    let record = boxed("gil-refresh", "gil-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["gil-kitchen-12"], &[]).await;

    let asked = pull_refresh::ask().await?;
    app.travel(1.seconds());
    refuse(&record).await?;
    for asked in asked {
        assert!(!asked.publish().await?, "nothing is kept");
    }

    let stored = visibility::stored(record.user_id, &record.target()?.repository)
        .await?
        .expect("an answer");
    assert!(stored.refuses(), "the newer refusal stands");
    assert!(status_of("gil-kitchen-12").await?.is_none());
    app.get("/boxes/gil-kitchen-12/status")
        .with_cookies_from(&gil)
        .await
        .assert_json(json!({ "pull": null, "github_refused": true }));

    Ok(())
}

async fn warnings_page(app: &Application, person: &TestResponse) -> Vec<Value> {
    let page = app.get("/warnings").with_cookies_from(person).await;
    let page = page.assert_inertia();
    page.component("Warnings").etc();
    page.prop("warnings").and_then(Value::as_array).cloned().unwrap()
}

/// Blocker 2: once GitHub refuses the launcher the repository, the Warnings page shows nothing the
/// tick read of the pull request, as the card shows nothing.
#[laravel::test(app = simulated_app)]
async fn a_refusal_hides_a_failing_pull_requests_details_on_the_warnings_page(app: Application) -> laravel::Result<()> {
    let hal = simulated_sign_in(&app, "hal-refresh", "moyn-dev/kitchen#12").await;
    let record = boxed("hal-refresh", "hal-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["hal-kitchen-12"], &[]).await;
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    let page = warnings_page(&app, &hal).await;
    assert_eq!(page.len(), 1);
    assert_eq!(page[0]["pull"]["number"], 12, "allowed, its details show");

    refuse(&record).await?;
    app.tick("warnings").await?;
    let page = warnings_page(&app, &hal).await;
    assert_eq!(page.len(), 1, "the row is listed, as counted");
    assert_eq!(page[0]["pull"], Value::Null, "nothing GitHub said");
    assert_eq!(page[0]["machine"], Value::Null);

    Ok(())
}

/// Review 2, finding 4: Alice's Box A read pull request 21 passing, then stopped. Eleven minutes
/// on, her Box B reads it failing: the newer whole read decides, and A's older pass closes nothing.
#[laravel::test(app = live_app)]
async fn a_newer_read_of_another_box_decides_the_warning(app: Application) -> laravel::Result<()> {
    let statuses = Arc::new(AtomicU8::new(PASS));
    let runs = Arc::new(AtomicU8::new(PASS));
    let _http = github_with_sources(statuses.clone(), runs.clone());
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    boxed("alice", "alice-kitchen-7-2", "issues", 7, "issues/7").await?;

    let processes = listed(&["alice-kitchen-7"], &["alice-kitchen-7-2"]).await;
    app.tick("pull-refresh").await?;
    drop(processes);
    assert!(status_of("alice-kitchen-7").await?.is_some(), "A read it");

    app.travel(11.minutes());
    runs.store(FAIL, Ordering::SeqCst);
    let _processes = listed(&["alice-kitchen-7-2"], &["alice-kitchen-7"]).await;
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1, "B's newer failure");

    Ok(())
}

/// Review 2, finding 3: a card read pull request 21 passing, and its checks were kept for ten
/// minutes. Then they fail on the same commit. The tick reads through the same cache as the card,
/// so it never reads a failure the card's next ask would stamp over with the older pass: no
/// warning opens and closes again. Once the pass is old enough to be asked again, the tick reads
/// the failure, and the card's next ask reads it too.
#[laravel::test(app = live_app)]
async fn a_cards_ask_never_closes_a_failure_the_tick_read(app: Application) -> laravel::Result<()> {
    let statuses = Arc::new(AtomicU8::new(PASS));
    let runs = Arc::new(AtomicU8::new(PASS));
    let _http = github_with_sources(statuses.clone(), runs.clone());
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "checks": "passing" } }));

    runs.store(FAIL, Ordering::SeqCst);
    app.travel(3.minutes());
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    let after_tick = warnings_count(&app, &alice).await;
    app.travel(30.seconds());
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status").await;
    app.tick("warnings").await?;
    assert!(
        warnings_count(&app, &alice).await.as_u64() >= after_tick.as_u64(),
        "the card's ask closed what the tick read"
    );

    app.travel(8.minutes());
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1, "the tick reads the failure");
    app.travel(30.seconds());
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "checks": "failing" } }));
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1, "and the card");

    Ok(())
}

/// Blocker 5, review 2 finding 6 and review 3 blocker 5: a status kept before #554, under the key
/// that named no Launch, is read for a Box launched before this Kitchen first booted with the new
/// key, whenever it was checked: the card and the Warnings show at the deploy what they showed
/// before it. For a Box launched since, one kept there is an earlier Launch's, however late it
/// was checked: a card of before #554 that took its lock late could write it a minute and more
/// after the relaunch.
#[laravel::test(app = simulated_app)]
async fn a_status_kept_before_the_deploy_is_read_for_a_box_launched_before_it(app: Application) -> laravel::Result<()> {
    let ivy = simulated_sign_in(&app, "ivy-refresh", "moyn-dev/kitchen#12").await;
    let record = boxed("ivy-refresh", "ivy-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["ivy-kitchen-12"], &[]).await;
    app.tick("pull-refresh").await?;
    let store = cache::store("database")?;
    let key = pull_status::key(&record)?;
    let mut status: pull_status::BoxStatus = store.get(&key).await?.expect("kept");
    store.forget(&key).await?;
    let legacy = format!("box-status:{}:{}", record.machine, record.target()?);

    // Launched after this Kitchen first booted: a late write of the Launch before.
    status.checked_at = Some(record.launched_at + 61.seconds());
    store.put(&legacy, &status, 7.days()).await?;
    assert!(status_of("ivy-kitchen-12").await?.is_none(), "an earlier Launch's");

    // Launched before it: what a Kitchen of before #554 showed, also within a minute.
    store
        .put("box-status:keyed-since", record.launched_at + 1.seconds(), 8.days())
        .await?;
    status.checked_at = Some(record.launched_at + 50.seconds());
    store.put(&legacy, &status, 7.days()).await?;
    assert!(status_of("ivy-kitchen-12").await?.is_some(), "read under the old key");
    app.travel(61.seconds());
    app.get("/boxes/ivy-kitchen-12/status")
        .with_cookies_from(&ivy)
        .await
        .assert_json(json!({ "pull": { "number": 12, "checks": "failing" } }));
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &ivy).await, 1);

    store.forget("box-status:keyed-since").await?;
    assert!(
        status_of("ivy-kitchen-12").await?.is_none(),
        "unknown when the Kitchen first booted"
    );

    Ok(())
}

/// Blocker 6: GitHub says Alice's token has less than a fifth of its hourly limit left. The tick
/// stops asking for her until the limit's reset, and leaves the rest to her own pages.
#[laravel::test(app = live_app)]
async fn a_launchers_last_fifth_of_their_rate_limit_is_left_to_them(app: Application) -> laravel::Result<()> {
    let reset = Timestamp::from(laravel::now()).as_second() + 600;
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", move |_: &Request| {
            client::response()
                .header("x-ratelimit-limit", "5000")
                .header("x-ratelimit-remaining", "999")
                .header("x-ratelimit-reset", &reset.to_string())
                .json(json!({ "permissions": { "pull": true } }))
        })
        .with("api.github.com/repos/moyn-dev/kitchen/*", 404)
        .with_github();
    alice_through_github(&app).await;
    for number in 1..=3 {
        boxed("alice", &format!("alice-kitchen-{number}"), "pull", 30 + number, "fix").await?;
    }
    let _processes = listed(&["alice-kitchen-1", "alice-kitchen-2", "alice-kitchen-3"], &[]).await;

    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1, "the first answer says the rest is hers");
    app.travel(9.minutes());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1, "nothing before the reset");
    app.travel(2.minutes());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 2, "after it, and still below the reserve");

    Ok(())
}

/// GitHub as Alice's busiest Box meets it: its own pull request 20, from `issues/7`, is the
/// oldest, and ten follow-ups, 21 to 30, are newer. 21's check runs fail.
fn github_with_eleven_pulls() -> client::HttpFake {
    let pull = |number: u64| {
        let branch = match number {
            20 => "issues/7".to_owned(),
            number => format!("issues/7-{number}"),
        };
        pull_json(number, &branch, &format!("sha{number}"))
    };
    let all: Vec<Value> = (20..=30).rev().map(pull).collect();
    client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*head=moyn-dev%3Aissues%2F7*",
            answer(json!([pull(20)])),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*per_page=100*",
            answer(json!(all)),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/*/reviews?*",
            answer(json!([])),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/*",
            move |request: &Request| {
                let number: u64 = request.url().rsplit('/').next().unwrap().parse().unwrap();
                answer(pull(number))
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/status?*",
            answer(json!({ "statuses": [{ "state": "success" }] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/check-runs?*",
            |request: &Request| {
                let conclusion = match request.url().contains("/sha21/") {
                    true => "failure",
                    false => "success",
                };
                answer(json!({ "check_runs": [{ "status": "completed", "conclusion": conclusion }] }))
            },
        )
        .with_github()
}

/// Review 2, finding 5 and review 3, blocker 4: Alice's Box of issue 7 names ten follow-up pull
/// requests and its own older one, 48 requests in all. One pass reads every one of them, and the
/// failure reaches the Warnings.
#[laravel::test(app = live_app)]
async fn the_busiest_box_is_read_whole_in_one_pass(app: Application) -> laravel::Result<()> {
    let http = github_with_eleven_pulls();
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    let before = sent_to_repos(&http);

    app.tick("pull-refresh").await?;

    assert_eq!(
        sent_to_repos(&http) - before,
        pull_refresh::MOST_REQUESTS as usize,
        "the repository, the branch, the 100 newest, the issue, and four for each pull request"
    );
    let status = status_of("alice-kitchen-7").await?.expect("kept");
    assert_eq!(status.pulls.len(), 11);
    assert_eq!(status.pull.map(|pull| pull.number), Some(20), "its own");
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1);

    Ok(())
}

/// Review 3, blocker 4: Alice's budget has 46 requests left in the last five minutes, enough for
/// the 44 of a Box of ten pull requests but not for the 48 of her busiest. The pass lists its pull
/// requests, finds that their details do not fit and sends none of them: no read is started that
/// cannot finish. Five minutes on, the whole read fits.
#[laravel::test(app = live_app)]
async fn a_box_is_admitted_against_its_exact_requests(app: Application) -> laravel::Result<()> {
    let http = github_with_eleven_pulls();
    alice_through_github(&app).await;
    let record = boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    let now = Timestamp::from(laravel::now());
    let spent = pull_refresh::IN_FIVE_MINUTES - 46;
    cache::store("database")?
        .put(
            &format!("pull-refresh:{}", record.user_id),
            json!({
                "window_start": now,
                "used": spent,
                "recent": vec![now; spent],
                "backoff_until": null,
                "streak": 0,
                "rejected": null,
            }),
            1.days(),
        )
        .await?;
    let before = sent_to_repos(&http);

    app.tick("pull-refresh").await?;
    assert_eq!(
        sent_to_repos(&http) - before,
        4,
        "the repository and the three lists, no detail"
    );
    assert!(status_of("alice-kitchen-7").await?.is_none());

    app.travel(5.minutes());
    app.tick("pull-refresh").await?;
    assert_eq!(status_of("alice-kitchen-7").await?.expect("kept").pulls.len(), 11);

    Ok(())
}

/// Review 2, finding 7: an answer that does not say what is left of the rate limit stops the
/// launcher for the pass, and keeps nothing.
#[laravel::test(app = live_app)]
async fn an_answer_without_its_rate_limit_stops_the_launcher_for_the_pass(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            json!({ "permissions": { "pull": true } }),
        )
        .with_github();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    boxed("alice", "alice-kitchen-8", "issues", 8, "issues/8").await?;
    let _processes = listed(&["alice-kitchen-7", "alice-kitchen-8"], &[]).await;

    app.tick("pull-refresh").await?;

    assert_eq!(
        sent_to_repos(&http),
        1,
        "nothing after the answer without its rate limit"
    );
    assert!(status_of("alice-kitchen-7").await?.is_none());
    assert!(status_of("alice-kitchen-8").await?.is_none());

    Ok(())
}

/// Review 2, finding 7: the commit statuses say Alice's token is down to its reserve. The check
/// runs, the next request, are not sent.
#[laravel::test(app = live_app)]
async fn the_reserve_is_checked_before_each_request(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/status?*",
            client::response()
                .header("x-ratelimit-limit", "5000")
                .header("x-ratelimit-remaining", "999")
                .json(json!({ "statuses": [] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/check-runs?*",
            answer(json!({ "check_runs": [] })),
        )
        .with_github();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;

    app.tick("pull-refresh").await?;

    http.assert_not_sent(|request| request.url().contains("/check-runs"));
    assert!(
        status_of("alice-kitchen-7").await?.is_none(),
        "an incomplete read keeps nothing"
    );

    Ok(())
}

/// Review 2, finding 2: the Box is launched again while GitHub answers. Its launcher's answer for
/// the repository is not kept either: the fence holds before anything is written.
#[laravel::test(app = simulated_app)]
async fn a_publish_whose_fence_fails_keeps_no_repository_answer(app: Application) -> laravel::Result<()> {
    simulated_sign_in(&app, "jo-refresh", "").await;
    let record = boxed("jo-refresh", "jo-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["jo-kitchen-12"], &[]).await;

    let asked = pull_refresh::ask().await?;
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        launched_at: Timestamp::from(laravel::now()) + 1.seconds(),
    })
    .await?;
    for asked in asked {
        assert!(!asked.publish().await?);
    }

    assert!(
        visibility::stored(record.user_id, &record.target()?.repository)
            .await?
            .is_none()
    );

    Ok(())
}

// Review 3 of PR #600.

/// GitHub as Alice meets it with pull requests 31 and 32, each a Box's own. Pull request 32 is
/// answered `401` while `rejected` says so, the repository too while `all_rejected` does.
fn github_rejecting(rejected: Arc<AtomicBool>, all_rejected: Arc<AtomicBool>) -> client::HttpFake {
    client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/32",
            move |_: &Request| match rejected.load(Ordering::SeqCst) {
                true => client::response().status(401),
                false => answer(pull_json(32, "fix-32", "sha32")),
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/31",
            answer(pull_json(31, "fix-31", "sha31")),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/*/reviews?*",
            answer(json!([])),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/status?*",
            answer(json!({ "statuses": [] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/*/check-runs?*",
            answer(json!({ "check_runs": [] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            move |_: &Request| match all_rejected.load(Ordering::SeqCst) {
                true => client::response().status(401),
                false => answer(json!({ "permissions": { "pull": true, "push": true } })),
            },
        )
        .with_github()
}

/// Review 3, blocker 1: GitHub refused Alice the repository, and a card stored it. In the next
/// pass the tick reads her first Box with an allow, then GitHub answers `401` for her second
/// with the same token. Nothing the token read in the pass is kept: the refusal stands.
#[laravel::test(app = live_app)]
async fn a_token_rejected_in_a_pass_discards_what_it_read_in_it(app: Application) -> laravel::Result<()> {
    let _http = github_rejecting(Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
    alice_through_github(&app).await;
    let first = boxed("alice", "alice-kitchen-1", "pull", 31, "fix-31").await?;
    boxed("alice", "alice-kitchen-2", "pull", 32, "fix-32").await?;
    let _processes = listed(&["alice-kitchen-1", "alice-kitchen-2"], &[]).await;
    refuse(&first).await?;
    app.travel(1.seconds());

    let asked = pull_refresh::ask().await?;
    assert!(asked.is_empty(), "{asked:?}");

    let stored = visibility::stored(first.user_id, &first.target()?.repository)
        .await?
        .expect("an answer");
    assert!(stored.refuses(), "the refusal stands");
    assert!(status_of("alice-kitchen-1").await?.is_none());

    Ok(())
}

/// Review 3, blocker 1: a pass read Alice's Box with her token. Before it publishes, another pass
/// stores that GitHub rejects the token: the fence refuses the answer.
#[laravel::test(app = live_app)]
async fn a_token_rejected_before_the_publish_keeps_nothing(app: Application) -> laravel::Result<()> {
    let all_rejected = Arc::new(AtomicBool::new(false));
    let _http = github_rejecting(Arc::new(AtomicBool::new(false)), all_rejected.clone());
    alice_through_github(&app).await;
    let first = boxed("alice", "alice-kitchen-1", "pull", 31, "fix-31").await?;
    let _processes = listed(&["alice-kitchen-1"], &[]).await;

    let asked = pull_refresh::ask().await?;
    assert_eq!(asked.len(), 1);
    all_rejected.store(true, Ordering::SeqCst);
    app.travel(3.minutes());
    assert!(pull_refresh::ask().await?.is_empty());
    for asked in asked {
        assert!(!asked.publish().await?, "the token was rejected since");
    }

    assert!(
        visibility::stored(first.user_id, &first.target()?.repository)
            .await?
            .is_none()
    );
    assert!(status_of("alice-kitchen-1").await?.is_none());

    Ok(())
}

fn checks_key(sha: &str) -> String {
    format!("pull-checks:moyn-dev/kitchen#21:{sha}:2026-12-15T10:00:00Z")
}

/// Review 3, blocker 2: a card read pull request 21 passing at t0, and the pass was kept. Nine
/// minutes on the tick starts and reuses it. A card's ask that started a second before the tick
/// reads the checks after the kept pass expired, failing, and keeps that. The tick's status
/// counts as read at t0, by its oldest answer, and does not replace the card's newer failure,
/// though its own read started later.
#[laravel::test(app = live_app)]
async fn a_reused_pass_never_replaces_a_newer_read(app: Application) -> laravel::Result<()> {
    let statuses = Arc::new(AtomicU8::new(PASS));
    let runs = Arc::new(AtomicU8::new(PASS));
    let _http = github_with_sources(statuses.clone(), runs.clone());
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    app.freeze_second();
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "checks": "passing" } }));

    app.travel(9.minutes());
    let asked = pull_refresh::ask().await?;
    assert_eq!(asked.len(), 1);

    // The card's read, a second before the tick's, meets the pass expired.
    runs.store(FAIL, Ordering::SeqCst);
    cache::store("database")?.forget(&checks_key("abc123")).await?;
    app.travel((-1).seconds());
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "checks": "failing" } }));
    app.travel(2.seconds());

    for asked in asked {
        assert!(!asked.publish().await?, "the tick's read is older");
    }
    let kept = status_of("alice-kitchen-7").await?.expect("kept");
    assert_eq!(kept.pull.expect("21").checks, pull_status::Checks::Failing);

    Ok(())
}

/// Review 3, the premise of blockers 2 and 3: a card's ask keeps its status only over an older
/// read, as the tick does. A status the tick read after the card's reused pass stands.
#[laravel::test(app = live_app)]
async fn a_cards_ask_never_replaces_a_newer_read(app: Application) -> laravel::Result<()> {
    let statuses = Arc::new(AtomicU8::new(PASS));
    let runs = Arc::new(AtomicU8::new(PASS));
    let http = github_with_sources(statuses.clone(), runs.clone());
    let alice = alice_through_github(&app).await;
    let record = boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    app.freeze_second();
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status").await;
    let store = cache::store("database")?;
    let key = pull_status::key(&record)?;

    // A read that started 30 seconds on, the pass read afresh, kept by the tick.
    app.travel(30.seconds());
    let mut newer: pull_status::BoxStatus = store.get(&key).await?.expect("kept");
    newer.checked_at = Some(Timestamp::from(laravel::now()));
    newer.read_since = newer.checked_at;
    newer.title = Some("The tick's read".to_owned());
    store.put(&key, &newer, 7.days()).await?;

    // The card asks again, and reuses the pass it read at the start.
    app.travel(30.seconds());
    let issue_asks = |http: &client::HttpFake| {
        http.sent()
            .iter()
            .filter(|request| request.url().contains("/issues/7"))
            .count()
    };
    let before = issue_asks(&http);
    app.get("/boxes/alice-kitchen-7/status").with_cookies_from(&alice).await;
    for _ in 0..1000 {
        if issue_asks(&http) > before {
            break;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    assert!(issue_asks(&http) > before, "the card asked");
    store
        .lock(&format!("{key}:refreshing"), 10.seconds())
        .block(5.seconds())
        .get(|| async { laravel::Result::Ok(()) })
        .await?;

    let kept: pull_status::BoxStatus = store.get(&key).await?.expect("kept");
    assert_eq!(kept.title.as_deref(), Some("The tick's read"));

    Ok(())
}

/// Review 3, the premise of blockers 2 and 3, on the Warnings: Alice's Box A holds pull request 21
/// passing, a pass read at t0 and reused in a read that started at t2. Her Box B read 21 failing
/// at t1, between them. The Warnings order the reads of 21 by when GitHub gave them: B's failure
/// is the newer, and it warns.
#[laravel::test(app = live_app)]
async fn the_warnings_order_a_pull_requests_reads_by_when_github_gave_them(app: Application) -> laravel::Result<()> {
    let statuses = Arc::new(AtomicU8::new(PASS));
    let runs = Arc::new(AtomicU8::new(FAIL));
    let _http = github_with_sources(statuses, runs);
    let alice = alice_through_github(&app).await;
    let a = boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let b = boxed("alice", "alice-kitchen-7-2", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7", "alice-kitchen-7-2"], &[]).await;
    app.freeze_second();
    app.tick("pull-refresh").await?;
    let store = cache::store("database")?;
    let t0 = Timestamp::from(laravel::now());
    let (t1, t2) = (t0 + 1.minutes(), t0 + 2.minutes());

    let mut failing: pull_status::BoxStatus = store.get(&pull_status::key(&b)?).await?.expect("kept");
    assert_eq!(failing.pulls[0].checks, pull_status::Checks::Failing);
    failing.checked_at = Some(t1);
    failing.read_since = Some(t1);
    failing.pulls[0].read_at = Some(t1);
    store.put(&pull_status::key(&b)?, &failing, 7.days()).await?;
    let mut passing = failing.clone();
    passing.pulls[0].checks = pull_status::Checks::Passing;
    passing.pulls[0].read_at = Some(t0);
    passing.pull = Some(passing.pulls[0].clone());
    passing.checked_at = Some(t2);
    passing.read_since = Some(t0);
    store.put(&pull_status::key(&a)?, &passing, 7.days()).await?;

    app.travel(2.minutes());
    app.tick("warnings").await?;
    assert_eq!(
        warnings_count(&app, &alice).await,
        1,
        "B's failure, read after A's pass"
    );

    Ok(())
}
