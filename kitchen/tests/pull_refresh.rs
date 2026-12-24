//! The `pull-refresh` tick (#554): pull request status of running Boxes, asked of GitHub in the
//! background with each launcher's own token, so the Warnings count shows a failing pull request
//! with no page open.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use app::actions::pull_refresh::{self, Outcome};
use app::actions::{pull_status, visibility};
use app::models::{BoxRecord, User, Warning};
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
    let http = github_with_pull_21(Arc::default());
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
    let http = github_with_pull_21(Arc::default());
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
            json!({ "title": "The live title", "state": "open" }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*head=moyn-dev%3Aissues%2F7*",
            json!([pull]),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls?*per_page=100*",
            json!([pull]),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/21/reviews?*", json!([]))
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/21", pull.clone())
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            json!({ "permissions": { "pull": true, "push": true } }),
        )
        .prevent_stray_requests()
    }
}

/// GitHub as Alice meets it: pull request 21 was opened from `issues/7` of `moyn-dev/kitchen`.
/// Its commit statuses pass. Its check runs fail, or are refused to her token while `refused`
/// holds.
fn github_with_pull_21(refused: Arc<AtomicBool>) -> client::HttpFake {
    github_refusing(refused, Arc::default())
}

/// [`github_with_pull_21`], whose commit statuses are refused too while `statuses` holds.
fn github_refusing(refused: Arc<AtomicBool>, statuses: Arc<AtomicBool>) -> client::HttpFake {
    let runs = refused.clone();
    client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/status?*",
            move |_: &Request| match statuses.load(Ordering::SeqCst) {
                true => client::response().status(404),
                false => client::response().json(json!({ "state": "success", "statuses": [{ "state": "success" }] })),
            },
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/check-runs?*",
            move |_: &Request| match runs.load(Ordering::SeqCst) {
                true => client::response()
                    .status(403)
                    .json(json!({ "message": "Resource not accessible by integration" })),
                false => client::response().json(json!({
                    "check_runs": [{ "status": "completed", "conclusion": "failure" }],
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

/// Alice has two Boxes of issue 7, on one branch: one pass asks each question once for both.
#[laravel::test(app = live_app)]
async fn one_pass_asks_each_question_once_for_the_boxes_that_share_it(app: Application) -> laravel::Result<()> {
    let http = github_with_pull_21(Arc::default());
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    boxed("alice", "alice-kitchen-7-2", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7", "alice-kitchen-7-2"], &[]).await;

    app.tick("pull-refresh").await?;

    for machine in ["alice-kitchen-7", "alice-kitchen-7-2"] {
        let status = status_of(machine).await?.expect("kept");
        assert_eq!(status.pull.expect("pull request 21").number, 21);
        assert_eq!(status.title.as_deref(), Some("The live title"));
    }
    // The repository, the branch's pull requests, the 100 newest, the issue, pull request 21, its
    // commit statuses, its check runs and its reviews: once each.
    assert_eq!(sent_to_repos(&http), 8);

    Ok(())
}

/// Alice's check runs fail, and her warning opens. Then GitHub refuses her token the check runs:
/// the status keeps their failure with its time, and the warning stays open, though the commit
/// statuses still pass.
#[laravel::test(app = live_app)]
async fn checks_github_no_longer_lets_be_read_keep_their_failure_and_its_warning(
    app: Application,
) -> laravel::Result<()> {
    let refused = Arc::new(AtomicBool::new(false));
    let _http = github_with_pull_21(refused.clone());
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;

    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1);
    let first = status_of("alice-kitchen-7").await?.expect("kept");

    refused.store(true, Ordering::SeqCst);
    app.travel(3.minutes());
    let asked = pull_refresh::ask().await?;
    assert!(matches!(asked[0].outcome(), Outcome::ChecksUnreadable(_)));
    for asked in asked {
        assert!(asked.publish().await?);
    }
    let status = status_of("alice-kitchen-7").await?.expect("kept");
    assert!(status.checked_at > first.checked_at, "a newer status");
    let pull = status.pull.expect("pull request 21");
    assert_eq!(pull.checks, pull_status::Checks::Failing);
    let runs = pull.sources.and_then(|sources| sources.runs).expect("the runs carried");
    let first_runs = first
        .pull
        .and_then(|pull| pull.sources)
        .and_then(|sources| sources.runs);
    assert_eq!(Some(runs), first_runs, "as they were read, with that time");

    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1, "the warning stays open");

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

/// A card's ask saw Alice's checks fail. Then GitHub refuses her token both sources, and the tick
/// has no read of them to carry: the warning is not closed.
#[laravel::test(app = live_app)]
async fn checks_no_source_could_be_read_of_close_no_warning(app: Application) -> laravel::Result<()> {
    let refused = Arc::new(AtomicBool::new(false));
    let _http = github_refusing(refused.clone(), refused.clone());
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status")
        .await
        .assert_json(json!({ "pull": { "number": 21, "checks": "failing" } }));
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1);

    refused.store(true, Ordering::SeqCst);
    app.travel(3.minutes());
    app.tick("pull-refresh").await?;
    let pull = status_of("alice-kitchen-7")
        .await?
        .and_then(|status| status.pull)
        .expect("kept");
    assert_eq!(pull.sources, Some(Default::default()), "no source was read");

    app.tick("warnings").await?;
    // Not seen, it leaves the count, as a Box that does not answer does, and stays open with its
    // dismissal.
    let open = Warning::query().filter(Warning::closed_at.is_null()).get().await?;
    assert_eq!(open.len(), 1, "the warning stays open");

    Ok(())
}
