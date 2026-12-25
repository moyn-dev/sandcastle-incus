//! The `pull-refresh` tick (#554): the card's own ask, run in the background for a person's own
//! running Boxes with their own token, so the Warnings count shows a failing pull request with no
//! page open.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use app::actions::{github, pull_status, visibility};
use app::models::{BoxRecord, User, Warning};
use laravel::auth::social::Token;
use laravel::cache;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::process::{self, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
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

/// The same in launcher mode: a launcher's token is their grant's.
fn launcher_app() -> Application {
    app::testing::configure()
        .with_envs(LIVE)
        .with_env("KITCHEN_BOX_TOKEN", "launcher")
        .create()
}

fn switched_off_app() -> Application {
    app::testing::configure()
        .with_envs(LIVE)
        .with_env("KITCHEN_PULL_REFRESH", "false")
        .create()
}

/// `login` signs in to simulated GitHub, writing to `moyn-dev/kitchen`, where `failing` fails its
/// checks. Each test signs in people of its own: the newest sign-in's token is kept in the
/// process, which the tests share.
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
async fn the_tick_refreshes_a_running_box_and_the_warnings_count_shows_its_failing_pull_request(
    app: Application,
) -> laravel::Result<()> {
    let ann = simulated_sign_in(&app, "ann-refresh", "moyn-dev/kitchen#12").await;
    boxed("ann-refresh", "ann-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["ann-kitchen-12"], &[]).await;

    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &ann).await, 0, "no status, no warning");

    app.tick("pull-refresh").await?;
    let pull = status_of("ann-kitchen-12").await?.expect("kept").pull.expect("12");
    assert_eq!(pull.checks, pull_status::Checks::Failing);
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &ann).await, 1);

    Ok(())
}

/// A teammate's open card asks for the shared status every 45 seconds, so it is never stale. The
/// tick still asks with the launcher's token as their allow ages, so their warning stays past
/// `warnings::ALLOWED_FOR` for as long as the teammate keeps the card open (ADR-0007).
#[laravel::test(app = simulated_app)]
async fn a_teammates_card_keeps_no_launchers_allow_from_being_renewed(app: Application) -> laravel::Result<()> {
    let ivy = simulated_sign_in(&app, "ivy-refresh", "moyn-dev/kitchen#12").await;
    let record = boxed("ivy-refresh", "ivy-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["ivy-kitchen-12"], &[]).await;
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &ivy).await, 1);

    let key = format!("box-status:{}:{}", record.machine, record.target()?);
    for _ in 0..12 {
        app.travel(1.minutes());
        let mut teammates = status_of("ivy-kitchen-12").await?.expect("kept");
        teammates.checked_at = Some(Timestamp::from(laravel::now()));
        cache::store("database")?.put(&key, &teammates, 7.days()).await?;
        app.tick("pull-refresh").await?;
        app.tick("warnings").await?;
    }
    assert_eq!(
        warnings_count(&app, &ivy).await,
        1,
        "12 minutes on, her allow is renewed"
    );

    Ok(())
}

/// Ivy's token reads the repository but not its failing checks (a sign-in App without check
/// permissions), while a teammate's card keeps the failing status fresh. The tick renews her allow
/// alone and writes nothing of the status, so her dismissed warning stays the same, dismissed
/// occurrence (ADR-0007).
#[laravel::test(app = simulated_app)]
async fn renewing_an_allow_beside_a_teammates_status_keeps_its_checks_and_a_dismissal(
    app: Application,
) -> laravel::Result<()> {
    let ivy = simulated_sign_in(&app, "ivy-refresh", "moyn-dev/kitchen#12").await;
    let record = boxed("ivy-refresh", "ivy-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["ivy-kitchen-12"], &[]).await;
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    let row = Warning::first_where(Warning::user_id.eq(record.user_id))
        .await?
        .expect("a warning");
    app.post("/warnings/dismissals")
        .with_cookies_from(&ivy)
        .json(json!({ "warning": row.id }))
        .await;
    let teammates = status_of("ivy-kitchen-12").await?.expect("kept");

    let ivy = simulated_sign_in(&app, "ivy-refresh", "").await;
    let key = format!("box-status:{}:{}", record.machine, record.target()?);
    for _ in 0..12 {
        app.travel(1.minutes());
        let fresh = pull_status::BoxStatus {
            checked_at: Some(Timestamp::from(laravel::now())),
            ..teammates.clone()
        };
        cache::store("database")?.put(&key, &fresh, 7.days()).await?;
        app.tick("pull-refresh").await?;
        app.tick("warnings").await?;
    }

    assert_eq!(warnings_count(&app, &ivy).await, 0, "still dismissed");
    app.get("/warnings")
        .with_cookies_from(&ivy)
        .await
        .assert_inertia()
        .equals("dismissed", 1)
        .etc();
    assert_eq!(
        Warning::query()
            .filter(Warning::user_id.eq(record.user_id))
            .get()
            .await?
            .len(),
        1,
        "one occurrence"
    );
    let kept = status_of("ivy-kitchen-12").await?.expect("kept");
    assert_eq!(
        kept.pull.map(|pull| pull.checks),
        Some(pull_status::Checks::Failing),
        "the teammate's checks"
    );

    Ok(())
}

/// A slow allow never undoes a newer refusal (ADR-0007). A teammate keeps Alice's failing status
/// fresh, so the tick asks only her access. GitHub still allows it, but the answer is slow: a
/// newer ask, started 3 seconds later, stores GitHub's refusal first. The late allow is dropped,
/// and Alice's warning stays hidden.
#[laravel::test(app = live_app)]
async fn a_late_allow_never_undoes_a_newer_refusal(app: Application) -> laravel::Result<()> {
    let http = github_with_pull_21();
    let alice = alice_through_github(&app).await;
    let record = boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1);

    app.travel(3.minutes());
    let key = format!("box-status:{}:{}", record.machine, record.target()?);
    let mut teammates = status_of("alice-kitchen-7").await?.expect("kept");
    teammates.checked_at = Some(Timestamp::from(laravel::now()));
    cache::store("database")?.put(&key, &teammates, 7.days()).await?;
    let asked_access = || {
        http.sent()
            .iter()
            .filter(|request| request.url().ends_with("/repos/moyn-dev/kitchen"))
            .count()
    };
    let before = asked_access();
    // The allow's answer is held back while the newer refusal is stored.
    let stored = format!("repository-access:{}:moyn-dev/kitchen", record.user_id);
    let slow = cache::store("database")?.lock(&format!("{stored}:writing"), 1.minutes());
    assert!(slow.acquire().await?);
    let newer_refusal = async {
        let store = cache::store("database")?;
        while asked_access() == before {
            tokio::task::yield_now().await;
        }
        app.travel(3.seconds());
        let refusal = visibility::Stored {
            access: github::RepositoryAccess::None,
            at: Timestamp::from(laravel::now()),
        };
        store.put(&stored, &refusal, 7.days()).await?;
        slow.release().await?;
        Ok::<(), laravel::Error>(())
    };
    let (ticked, refused) = tokio::join!(app.tick("pull-refresh"), newer_refusal);
    ticked?;
    refused?;

    let kept = visibility::stored(record.user_id, &record.target()?.repository)
        .await?
        .expect("an answer");
    assert!(kept.refuses(), "the newer refusal stands");
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 0);

    Ok(())
}

/// An ask of the launcher's access alone does not count as a try of the status (ADR-0007). A
/// teammate's status is 110 seconds old when the tick renews Ivy's allow beside it. 15 seconds
/// later it is older than the tick's two minutes, and the next pass asks for the status itself.
#[laravel::test(app = simulated_app)]
async fn renewing_an_allow_does_not_delay_the_next_status_ask(app: Application) -> laravel::Result<()> {
    simulated_sign_in(&app, "ivy-renew", "moyn-dev/kitchen#12").await;
    let record = boxed("ivy-renew", "ivy-renew-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["ivy-renew-12"], &[]).await;
    app.tick("pull-refresh").await?;

    app.travel(5.minutes());
    let key = format!("box-status:{}:{}", record.machine, record.target()?);
    let mut teammates = status_of("ivy-renew-12").await?.expect("kept");
    let teammates_at = Timestamp::from(laravel::now()) - 110.seconds();
    teammates.checked_at = Some(teammates_at);
    cache::store("database")?.put(&key, &teammates, 7.days()).await?;
    app.tick("pull-refresh").await?;
    assert_eq!(
        status_of("ivy-renew-12").await?.expect("kept").checked_at,
        Some(teammates_at),
        "only her access was asked"
    );

    app.travel(15.seconds());
    app.tick("pull-refresh").await?;
    assert!(
        status_of("ivy-renew-12").await?.expect("kept").checked_at > Some(teammates_at),
        "the status is asked for again"
    );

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

/// GitHub refuses Fay the repository: the tick's ask, the card's, stores the refusal and keeps
/// no status, so no warning shows.
#[laravel::test(app = simulated_app)]
async fn a_refused_launcher_gets_no_status_and_no_warning(app: Application) -> laravel::Result<()> {
    let fay = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "fay-refresh"),
            ("read", "moyn-dev/secret"),
            ("failing", "moyn-dev/kitchen#12"),
        ])
        .await;
    let record = boxed("fay-refresh", "fay-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["fay-kitchen-12"], &[]).await;

    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;

    let stored = visibility::stored(record.user_id, &record.target()?.repository)
        .await?
        .expect("an answer");
    assert!(stored.refuses());
    assert!(status_of("fay-kitchen-12").await?.is_none());
    assert_eq!(warnings_count(&app, &fay).await, 0);

    Ok(())
}

/// Ida dismissed her failing pull request's warning. GitHub refuses her the repository for a
/// while, then lets her read it again, and the pull request still fails on the same commit. Her
/// dismissal holds: a refusal changes no row.
#[laravel::test(app = simulated_app)]
async fn access_coming_back_keeps_a_dismissal(app: Application) -> laravel::Result<()> {
    let ida = simulated_sign_in(&app, "ida-refresh", "moyn-dev/kitchen#12").await;
    let record = boxed("ida-refresh", "ida-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["ida-kitchen-12"], &[]).await;
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    let row = Warning::first_where(Warning::user_id.eq(record.user_id))
        .await?
        .expect("a warning");
    app.post("/warnings/dismissals")
        .with_cookies_from(&ida)
        .json(json!({ "warning": row.id }))
        .await;
    assert_eq!(warnings_count(&app, &ida).await, 0, "dismissed");

    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "ida-refresh"),
            ("read", "moyn-dev/secret"),
        ])
        .await;
    app.travel(3.minutes());
    app.tick("pull-refresh").await?;
    assert!(
        visibility::denied(record.user_id, &record.target()?.repository).await?,
        "refused"
    );
    app.tick("warnings").await?;

    let ida = simulated_sign_in(&app, "ida-refresh", "moyn-dev/kitchen#12").await;
    app.travel(3.minutes());
    app.tick("pull-refresh").await?;
    assert!(!visibility::denied(record.user_id, &record.target()?.repository).await?);
    app.tick("warnings").await?;

    assert_eq!(warnings_count(&app, &ida).await, 0, "still dismissed");
    app.get("/warnings")
        .with_cookies_from(&ida)
        .await
        .assert_inertia()
        .equals("dismissed", 1)
        .etc();

    Ok(())
}

/// The tick's ask of Hal's Box fails. Hal opens the card right after: it asks GitHub at once, as
/// it did before the tick, since the tick's failure waits only in the tick's own backoff.
#[laravel::test(app = simulated_app)]
async fn a_failed_tick_does_not_hold_back_the_card(app: Application) -> laravel::Result<()> {
    let hal = simulated_sign_in(&app, "hal-refresh", "moyn-dev/kitchen#12").await;
    boxed("hal-refresh", "hal-kitchen-12", "pull", 12, "simulated/12").await?;
    let _processes = listed(&["hal-kitchen-12"], &[]).await;
    let repository = "moyn-dev/kitchen".parse()?;
    github::set_simulated_trouble(&repository, true).await?;
    app.tick("pull-refresh").await?;
    github::set_simulated_trouble(&repository, false).await?;
    assert!(status_of("hal-kitchen-12").await?.is_none(), "the tick failed");

    app.travel(5.seconds());
    app.get("/boxes/hal-kitchen-12/status")
        .with_cookies_from(&hal)
        .await
        .assert_ok()
        .assert_json(json!({ "stale": false, "refreshing": true }));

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

    app.tick("pull-refresh").await?;
    for machine in &machines {
        assert!(status_of(machine).await?.is_some(), "{machine}");
    }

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

/// GitHub's answer with `body`, counting the token's requests as GitHub does: each answer says
/// what `left` was before it, less one, and that the hour starts again in ten minutes.
fn counted(left: &Arc<AtomicI64>, body: Value) -> impl Fn(&Request) -> client::FakeResponse + Send + Sync + 'static {
    let left = left.clone();
    let reset = Timestamp::from(laravel::now()).as_second() + 600;
    move |_: &Request| {
        let remaining = left.fetch_sub(1, Ordering::SeqCst) - 1;
        client::response()
            .header("x-ratelimit-limit", "5000")
            .header("x-ratelimit-remaining", &remaining.to_string())
            .header("x-ratelimit-reset", &reset.to_string())
            .json(body.clone())
    }
}

trait WithGitHub {
    fn with_github(self) -> Self;
    /// GitHub with `left` requests of the token's hour left before the first.
    fn with_github_left(self, left: &Arc<AtomicI64>) -> Self;
}

impl WithGitHub for client::HttpFake {
    fn with_github(self) -> Self {
        self.with_github_left(&Arc::new(AtomicI64::new(5000)))
    }

    fn with_github_left(self, left: &Arc<AtomicI64>) -> Self {
        let answer = |body: Value| counted(left, body);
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
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/21", answer(pull))
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/status?*",
            answer(json!({ "statuses": [{ "state": "success" }] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/check-runs?*",
            answer(json!({ "check_runs": [{ "status": "completed", "conclusion": "failure" }] })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            answer(json!({ "permissions": { "pull": true, "push": true } })),
        )
        .prevent_stray_requests()
    }
}

/// GitHub as Alice meets it: pull request 21 was opened from `issues/7` of `moyn-dev/kitchen`,
/// and its check runs fail.
fn github_with_pull_21() -> client::HttpFake {
    client::fake().with_github()
}

fn sent_to_repos(http: &client::HttpFake) -> usize {
    http.sent()
        .iter()
        .filter(|request| request.url().contains("/repos/"))
        .count()
}

#[laravel::test(app = live_app)]
async fn with_github_itself_the_tick_keeps_what_a_card_keeps(app: Application) -> laravel::Result<()> {
    let _http = github_with_pull_21();
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;

    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;

    let status = status_of("alice-kitchen-7").await?.expect("kept");
    assert_eq!(status.title.as_deref(), Some("The live title"));
    assert_eq!(status.pull.expect("21").checks, pull_status::Checks::Failing);
    assert_eq!(warnings_count(&app, &alice).await, 1);

    Ok(())
}

/// Alice's token from her sign-in lasts eight hours. After it the tick has no token of hers and
/// asks nothing: it never renews one, nor uses the App's.
#[laravel::test(app = live_app)]
async fn an_expired_token_asks_nothing(app: Application) -> laravel::Result<()> {
    let http = github_with_pull_21();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;

    app.travel(9.hours());
    app.tick("pull-refresh").await?;

    assert_eq!(sent_to_repos(&http), 0);
    assert!(status_of("alice-kitchen-7").await?.is_none());

    Ok(())
}

/// The tick's ask takes the launcher's token as it is once the Box's lock is held, as a card's
/// does. Alice's token has two seconds left when the tick reads it for her Box, and runs out
/// while the ask waits for the lock: the ask sends nothing with it.
#[laravel::test(app = live_app)]
async fn a_token_that_runs_out_before_the_lock_is_held_is_never_sent(app: Application) -> laravel::Result<()> {
    let http = github_with_pull_21();
    alice_through_github(&app).await;
    let record = boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let alice = User::first_where(User::login.eq("alice")).await?.expect("alice");

    app.travel((8 * 3600 - 2).seconds());
    assert!(
        github::own_token_now(&alice).await?.is_some(),
        "two seconds left when read"
    );
    app.travel(3.seconds());
    let asked = pull_status::refresh_now(alice, record).await?;

    assert!(
        matches!(asked, pull_status::Asked::Failed(_)),
        "no token once the lock is held"
    );
    assert_eq!(sent_to_repos(&http), 0, "the token that ran out is never sent");

    Ok(())
}

/// A card's ask of Alice's Box holds its lock: the tick's ask of the Box, the same ask, waits its
/// turn as a second card would, and sends nothing.
#[laravel::test(app = live_app)]
async fn a_tick_beside_a_cards_ask_is_a_second_card(app: Application) -> laravel::Result<()> {
    let http = github_with_pull_21();
    alice_through_github(&app).await;
    let record = boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    let key = format!("box-status:{}:{}:refreshing", record.machine, record.target()?);
    let card = cache::store("database")?.lock(&key, 2.minutes());
    assert!(card.acquire().await?, "the card asks");

    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 0, "the tick waits for the card");
    assert!(status_of("alice-kitchen-7").await?.is_none());

    card.release().await?;
    app.travel(3.minutes());
    app.tick("pull-refresh").await?;
    assert!(status_of("alice-kitchen-7").await?.is_some(), "its next turn");

    Ok(())
}

/// The tick and Alice's cards share pull request 21's checks, as two of her cards do. The tick
/// finds them passing; they are run again and fail on the same commit. A card 30 seconds later
/// reuses the pass, as a second card would, so the tick's next pass agrees with what the card
/// showed. Once the pass is ten minutes old a card asks again and sees the failure, which the
/// tick's next pass reads too: it never closes the warning the card's failure opened.
#[laravel::test(app = live_app)]
async fn the_tick_and_a_card_share_their_checks(app: Application) -> laravel::Result<()> {
    let rerun_failed = Arc::new(AtomicBool::new(false));
    let failed = rerun_failed.clone();
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/commits/abc123/check-runs?*",
            move |_: &Request| {
                let conclusion = match failed.load(Ordering::SeqCst) {
                    true => "failure",
                    false => "success",
                };
                answer(json!({ "check_runs": [{ "status": "completed", "conclusion": conclusion }] }))
            },
        )
        .with_github();
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    let checks = |status: Option<pull_status::BoxStatus>| status.expect("kept").pull.expect("21").checks;
    app.tick("pull-refresh").await?;
    assert_eq!(
        checks(status_of("alice-kitchen-7").await?),
        pull_status::Checks::Passing
    );

    rerun_failed.store(true, Ordering::SeqCst);
    app.travel(30.seconds());
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status").await;
    app.tick("warnings").await?;
    let after_card = warnings_count(&app, &alice).await;
    app.travel(3.minutes());
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    assert_eq!(
        warnings_count(&app, &alice).await,
        after_card,
        "the tick undoes no card"
    );

    app.travel(10.minutes());
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status").await;
    assert_eq!(
        checks(status_of("alice-kitchen-7").await?),
        pull_status::Checks::Failing
    );
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1);
    app.travel(3.minutes());
    app.tick("pull-refresh").await?;
    app.tick("warnings").await?;
    assert_eq!(warnings_count(&app, &alice).await, 1, "the card's failure holds");

    Ok(())
}

// The budget.

/// Alice's token has three requests left above her reserve when the tick asks about her first
/// Box. The ask crosses the reserve and runs to its end, as her card's would, so the Box's status
/// is kept. No other ask starts for her until the hour's reset GitHub gave, and her own pages have
/// the rest.
#[laravel::test(app = live_app)]
async fn a_launchers_last_fifth_of_their_rate_limit_is_left_to_them(app: Application) -> laravel::Result<()> {
    let http = client::fake().with_github_left(&Arc::new(AtomicI64::new(1003)));
    alice_through_github(&app).await;
    for letter in ["a", "b", "c"] {
        boxed("alice", &format!("alice-kitchen-{letter}"), "issues", 7, "issues/7").await?;
    }
    let _processes = listed(&["alice-kitchen-a", "alice-kitchen-b", "alice-kitchen-c"], &[]).await;
    let asks = || {
        http.sent()
            .iter()
            .filter(|request| request.url().ends_with("/repos/moyn-dev/kitchen"))
            .count()
    };

    app.tick("pull-refresh").await?;
    assert_eq!(asks(), 1, "the first ask leaves her only her reserve");
    let kept = status_of("alice-kitchen-a").await?.expect("the ask ran to its end");
    assert_eq!(kept.pull.expect("21").checks, pull_status::Checks::Failing);
    app.travel(9.minutes());
    app.tick("pull-refresh").await?;
    assert_eq!(asks(), 1, "nothing before the reset");
    app.travel(2.minutes());
    app.tick("pull-refresh").await?;
    assert_eq!(asks(), 2, "after it, and still at the reserve");

    Ok(())
}

/// GitHub refuses Alice the repository in an answer that leaves her only her reserve. The refusal
/// is GitHub's answer, so it is stored as a card stores it, and the tick asks nothing more for her.
#[laravel::test(app = live_app)]
async fn a_refusal_at_the_reserve_is_kept_and_ends_the_pass(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", |_: &Request| {
            client::response()
                .status(404)
                .header("x-ratelimit-limit", "5000")
                .header("x-ratelimit-remaining", "1000")
                .json(json!({ "message": "Not Found" }))
        })
        .with_github();
    alice_through_github(&app).await;
    let record = boxed("alice", "alice-kitchen-1", "pull", 31, "fix").await?;
    boxed("alice", "alice-kitchen-2", "pull", 32, "fix").await?;
    let _processes = listed(&["alice-kitchen-1", "alice-kitchen-2"], &[]).await;

    app.tick("pull-refresh").await?;

    assert!(visibility::denied(record.user_id, &record.target()?.repository).await?);
    assert_eq!(sent_to_repos(&http), 1, "nothing after the answer at the reserve");

    Ok(())
}

/// The last answer of the ask about Alice's first Box does not say what is left of her rate
/// limit. The ask runs to its end and keeps the status, and no other ask starts in the pass.
#[laravel::test(app = live_app)]
async fn an_ask_whose_last_answer_does_not_say_its_rate_limit_ends_the_pass(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen/pulls/21/reviews?*", json!([]))
        .with_github();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    boxed("alice", "alice-kitchen-8", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7", "alice-kitchen-8"], &[]).await;

    app.tick("pull-refresh").await?;

    let to_repository = http
        .sent()
        .iter()
        .filter(|request| request.url().ends_with("/repos/moyn-dev/kitchen"))
        .count();
    assert_eq!(to_repository, 1, "no second ask");
    assert!(
        status_of("alice-kitchen-7").await?.is_some(),
        "the first ran to its end"
    );
    assert!(status_of("alice-kitchen-8").await?.is_none());

    Ok(())
}

/// GitHub's rate limit stops the launcher's asks until its reset, and a later failure's shorter
/// wait never shortens it.
#[laravel::test(app = live_app)]
async fn a_rate_limit_waits_for_its_reset(app: Application) -> laravel::Result<()> {
    let reset = Timestamp::from(laravel::now()).as_second() + 600;
    let limited = Arc::new(AtomicBool::new(true));
    let answer_limited = limited.clone();
    let http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            move |_: &Request| match answer_limited.load(Ordering::SeqCst) {
                true => client::response()
                    .status(403)
                    .header("x-ratelimit-remaining", "0")
                    .header("x-ratelimit-reset", &reset.to_string()),
                false => answer(json!({ "permissions": { "pull": true } })),
            },
        )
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
    limited.store(false, Ordering::SeqCst);
    app.travel(2.minutes());
    app.tick("pull-refresh").await?;
    assert!(sent_to_repos(&http) > 1, "after it");

    Ok(())
}

/// A server error waits a minute, and each one after it twice as long.
#[laravel::test(app = live_app)]
async fn server_errors_double_the_wait(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/*", plenty(client::response().status(502)))
        .with_github();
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

/// Alice's Box of pull request 31 fails every ask. Her Box of 21 is asked in its turn all the
/// same: the failing one waits behind it.
#[laravel::test(app = live_app)]
async fn a_box_that_keeps_failing_starves_no_other(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/pulls/31",
            plenty(client::response().status(502)),
        )
        .with_github();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-31", "pull", 31, "fix").await?;
    boxed("alice", "alice-kitchen-21", "pull", 21, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-31", "alice-kitchen-21"], &[]).await;

    app.tick("pull-refresh").await?;
    assert!(
        status_of("alice-kitchen-21").await?.is_none(),
        "the pass stops at the failure"
    );
    app.travel(3.minutes());
    app.tick("pull-refresh").await?;

    assert!(status_of("alice-kitchen-21").await?.is_some());

    Ok(())
}

// Where an open card of the launcher would not ask, the tick does not ask either.

/// Alice's card asked 29 seconds ago, and GitHub refused her the repository. Her card would not
/// ask again for 30 seconds, so neither does the tick; once they are over it asks.
#[laravel::test(app = live_app)]
async fn the_tick_keeps_the_cards_refusal_cooldown(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            plenty(client::response().status(404)).json(json!({ "message": "Not Found" })),
        )
        .with_github();
    let alice = alice_through_github(&app).await;
    let record = boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    support::answered(&app, &alice, "/boxes/alice-kitchen-7/status").await;
    assert!(visibility::denied(record.user_id, &record.target()?.repository).await?);
    let by_the_card = sent_to_repos(&http);

    app.travel(29.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), by_the_card, "within the card's 30 seconds");

    app.travel(2.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), by_the_card + 1, "after them");

    Ok(())
}

/// Alice's card asked ten seconds ago and GitHub failed. Her card would not ask again for 30
/// seconds, so neither does the tick.
#[laravel::test(app = live_app)]
async fn the_tick_keeps_the_cards_wait_after_a_failure(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/*", plenty(client::response().status(502)))
        .with_github();
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    let status = support::answered(&app, &alice, "/boxes/alice-kitchen-7/status").await;
    assert_eq!(status.json()["stale"], true, "the card's ask failed");
    let by_the_card = sent_to_repos(&http);

    app.travel(10.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), by_the_card, "within the card's 30 seconds");

    app.travel(21.seconds());
    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), by_the_card + 1, "after them");

    Ok(())
}

/// Alice's cards failed on two of her Boxes a moment ago, so her card would not ask about them
/// for 30 seconds. They take no place in the pass: her third Box, whose checks fail, is asked
/// about in the first pass.
#[laravel::test(app = live_app)]
async fn boxes_the_card_would_not_ask_about_take_no_place(app: Application) -> laravel::Result<()> {
    let _http = github_with_pull_21();
    alice_through_github(&app).await;
    for letter in ["a", "b"] {
        let record = boxed("alice", &format!("alice-kitchen-{letter}"), "issues", 7, "issues/7").await?;
        let failed = format!("box-status:{}:{}:failed", record.machine, record.target()?);
        cache::store("database")?
            .put(&failed, Timestamp::from(laravel::now()), 7.days())
            .await?;
    }
    boxed("alice", "alice-kitchen-c", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-a", "alice-kitchen-b", "alice-kitchen-c"], &[]).await;

    app.tick("pull-refresh").await?;

    let status = status_of("alice-kitchen-c").await?.expect("asked in the first pass");
    assert_eq!(status.pull.expect("21").checks, pull_status::Checks::Failing);
    assert!(status_of("alice-kitchen-a").await?.is_none());

    Ok(())
}

// The token, as it is when each Box is asked about.

/// Alice's token has two seconds left when the pass begins, and her first Box takes three. Her
/// second Box is not asked about with the token that has run out since, as her card would not ask
/// with it.
#[laravel::test(app = live_app)]
async fn a_token_that_runs_out_during_the_pass_asks_about_no_further_box(app: Application) -> laravel::Result<()> {
    let slow = app.clone();
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", move |_: &Request| {
            slow.travel(3.seconds());
            answer(json!({ "permissions": { "pull": true } }))
        })
        .with_github();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-a", "pull", 21, "issues/7").await?;
    boxed("alice", "alice-kitchen-b", "pull", 21, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-a", "alice-kitchen-b"], &[]).await;

    app.travel((8 * 3600 - 2).seconds());
    app.tick("pull-refresh").await?;

    assert!(status_of("alice-kitchen-a").await?.is_some());
    assert!(status_of("alice-kitchen-b").await?.is_none(), "the token ran out");
    let to_repository = http
        .sent()
        .iter()
        .filter(|request| request.url().ends_with("/repos/moyn-dev/kitchen"))
        .count();
    assert_eq!(to_repository, 1, "only the first Box's");

    Ok(())
}

/// GitHub answers the tick's ask for Alice with a `401`, which holds her back a minute. She signs
/// in again: with the new token her card would ask at once, and so does the tick.
#[laravel::test(app = live_app)]
async fn a_new_sign_in_ends_the_wait(app: Application) -> laravel::Result<()> {
    let signed_in = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let refused = Arc::new(AtomicBool::new(true));
    let (count, unauthorized) = (signed_in.clone(), refused.clone());
    let http = client::fake()
        .with("github.com/login/oauth/access_token", move |_: &Request| {
            let n = count.fetch_add(1, Ordering::SeqCst);
            client::response().json(json!({
                "access_token": format!("ghu_alice_{n}"),
                "refresh_token": "ghr_alice",
                "expires_in": 28800,
            }))
        })
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            move |_: &Request| match unauthorized.load(Ordering::SeqCst) {
                true => plenty(client::response().status(401)).json(json!({ "message": "Bad credentials" })),
                false => answer(json!({ "permissions": { "pull": true } })),
            },
        )
        .with_github();
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;

    app.tick("pull-refresh").await?;
    assert_eq!(sent_to_repos(&http), 1, "refused");
    assert!(status_of("alice-kitchen-7").await?.is_none());

    refused.store(false, Ordering::SeqCst);
    app.travel(5.seconds());
    alice_through_github(&app).await;
    app.tick("pull-refresh").await?;

    assert!(status_of("alice-kitchen-7").await?.is_some(), "asked at once");

    Ok(())
}

// A card asking while the tick holds the Box.

/// The tick's ask of Alice's Box crosses her reserve halfway. It runs to its end all the same,
/// as her card's would, and keeps her status: the tick never holds a Box's lock without keeping
/// what it asked, except where GitHub fails a card too. Her card's next poll shows it at once,
/// without asking GitHub again.
#[laravel::test(app = live_app)]
async fn a_tick_that_crosses_the_reserve_keeps_what_it_asked_for_the_card(app: Application) -> laravel::Result<()> {
    let http = client::fake().with_github_left(&Arc::new(AtomicI64::new(1004)));
    let alice = alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;

    app.tick("pull-refresh").await?;
    http.assert_sent(|request| request.url().contains("/check-runs"));
    let by_the_tick = http.sent().len();

    app.travel(3.seconds());
    let status = support::answered(&app, &alice, "/boxes/alice-kitchen-7/status").await;
    assert_eq!(status.json()["stale"], false);
    assert_eq!(status.json()["refreshing"], false, "the tick's answer is fresh");
    assert_eq!(status.json()["pull"]["checks"], "failing");
    assert_eq!(http.sent().len(), by_the_tick, "the card asked GitHub nothing");

    Ok(())
}

// One launcher's trouble.

/// Bo's grant was written with another `APP_KEY` and cannot be read. Only Bo is skipped: Alice's
/// Box is asked about all the same, in this pass and the next.
#[laravel::test(app = launcher_app)]
async fn an_unreadable_grant_skips_only_its_launcher(app: Application) -> laravel::Result<()> {
    // A grant keeps only a token shaped as GitHub's.
    let _http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice0123456789abcdefghij", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with_github();
    let bo = create!(User::factory() {
        github_id: 990_777_u64,
        login: "bo-unreadable",
    })
    .await?;
    let token = Token {
        access: "ghu_bo0123456789abcdefghijklm".to_owned(),
        refresh: Some("ghr_bo".to_owned()),
        expires_at: Some(Timestamp::from(laravel::now()) + 8.hours()),
        scopes: Vec::new(),
    };
    app::actions::github_grant::keep(&bo, &token).await?;
    assert!(github::own_token_now(&bo).await?.is_some(), "a grant");
    laravel::db::query!("UPDATE github_grants SET access_token = 'written-with-another-key'")
        .statement()
        .await?;
    boxed("bo-unreadable", "bo-kitchen-7", "issues", 7, "issues/7").await?;
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["bo-kitchen-7", "alice-kitchen-7"], &[]).await;

    app.tick("pull-refresh").await?;

    assert!(status_of("alice-kitchen-7").await?.is_some());
    assert!(status_of("bo-kitchen-7").await?.is_none());

    Ok(())
}

// The journal.

/// The requests the tick sent to GitHub's API, the sign-in's left out.
fn sent_to_api(http: &client::HttpFake) -> usize {
    http.sent()
        .iter()
        .filter(|request| request.url().contains("api.github.com/repos/"))
        .count()
}

/// A pass logs one line per launcher with what it asked and why it ended, and one with the totals;
/// a pass with nothing due logs neither, and no line holds the token.
#[laravel::test(app = live_app)]
async fn a_pass_logs_one_line_per_launcher_and_its_totals(app: Application) -> laravel::Result<()> {
    let http = github_with_pull_21();
    alice_through_github(&app).await;
    let alice = User::first_where(User::login.eq("alice")).await?.expect("alice");
    boxed("alice", "alice-kitchen-7", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-7"], &[]).await;
    let (logged, _guard) = support::logs::capture();

    app.tick("pull-refresh").await?;

    let requests = sent_to_api(&http);
    let lines = logged.holding("a launcher's background refresh pass");
    assert_eq!(lines.len(), 1, "{}", logged.all());
    let line = &lines[0];
    for part in [
        format!("user={}", alice.id),
        "boxes_picked=1".to_owned(),
        "boxes_asked=1".to_owned(),
        "boxes_skipped=0".to_owned(),
        format!("requests={requests}"),
        format!("remaining={}", 5000 - requests),
        "limit=5000".to_owned(),
        "ended=\"done\"".to_owned(),
    ] {
        assert!(line.contains(&part), "{part} in {line}");
    }
    assert!(
        !line.contains("rate_until") && !line.contains("backoff_until"),
        "{line}"
    );
    let totals = logged.holding("the background refresh pass");
    assert_eq!(totals.len(), 1, "{}", logged.all());
    assert!(totals[0].contains("launchers=1 boxes_asked=1"), "{}", totals[0]);

    app.tick("pull-refresh").await?;
    assert_eq!(
        logged.holding("background refresh pass").len(),
        2,
        "nothing due, nothing logged"
    );
    assert!(!logged.all().contains("ghu_alice"), "{}", logged.all());

    Ok(())
}

/// An ask that leaves Alice only her reserve ends her part of the pass, and the line says so and
/// until when she waits.
#[laravel::test(app = live_app)]
async fn a_stop_at_the_reserve_is_logged_with_its_reset(app: Application) -> laravel::Result<()> {
    let _http = client::fake().with_github_left(&Arc::new(AtomicI64::new(1003)));
    alice_through_github(&app).await;
    boxed("alice", "alice-kitchen-a", "issues", 7, "issues/7").await?;
    boxed("alice", "alice-kitchen-b", "issues", 7, "issues/7").await?;
    let _processes = listed(&["alice-kitchen-a", "alice-kitchen-b"], &[]).await;
    let (logged, _guard) = support::logs::capture();

    app.tick("pull-refresh").await?;

    let lines = logged.holding("a launcher's background refresh pass");
    assert_eq!(lines.len(), 1, "{}", logged.all());
    let line = &lines[0];
    for part in [
        "boxes_picked=2",
        "boxes_asked=1",
        "limit=5000",
        "ended=\"reserve\"",
        "rate_until=",
    ] {
        assert!(line.contains(part), "{part} in {line}");
    }
    assert!(!line.contains("backoff_until"), "{line}");
    assert!(!logged.all().contains("ghu_alice"), "{}", logged.all());

    Ok(())
}
