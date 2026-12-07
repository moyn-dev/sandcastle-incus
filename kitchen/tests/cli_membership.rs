//! A CLI token ends with its person's membership of the organization (#314). The `CliTokens`
//! guard asks `actions::membership`, which trusts a positive answer for 5 minutes, cuts off a
//! person who left, and keeps serving for 24 hours while GitHub cannot be asked.
//!
//! The first half runs with a GitHub App of the Kitchen's own and `client::fake()` as GitHub, so
//! the calls can be counted. The second half runs with simulated GitHub, through the routes.

#[allow(dead_code)]
#[path = "github_app/support.rs"]
mod github_app;
mod support;

use std::sync::{Arc, Mutex};

use app::models::{CliToken, GitHubInstallation, Job, Permissions, RepositorySelection, User};
use laravel::http::client::{self, HttpFake, Request as Asked};
use laravel::model::{create, update};
use laravel::queue;
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const BOB: u64 = 4242;

/// A Kitchen that signs people in with real GitHub: no simulated token.
fn live_kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ])
        .create()
}

/// The Kitchen's App, installed on the organization with leave to read its members.
async fn app_on_the_organization() -> laravel::Result<()> {
    github_app::stored_app().await?;
    create!(GitHubInstallation {
        installation_id: 77_u64,
        account: ORG,
        repository_selection: RepositorySelection::All,
        permissions: (Permissions(serde_json::from_value(github_app::granted()).unwrap())),
        suspended: false,
    })
    .await?;

    Ok(())
}

/// bob, who signed in before the Kitchen asked about members again, and a CLI token of his.
async fn bob() -> laravel::Result<(User, String)> {
    let user = create!(User::factory() {
        login: "bob",
        github_id: BOB,
    })
    .await?;
    let token = "bobs-cli-token".to_owned();
    create!(CliToken {
        user_id: user.id,
        name: "sc in a test",
        token_hash: sha256(&token),
        created_at: laravel::now(),
    })
    .await?;

    Ok((user, token))
}

/// What GitHub says of bob's membership, to change while a test runs.
type Answer = Arc<Mutex<Value>>;

fn says(answer: &Answer, said: Value) {
    *answer.lock().unwrap() = said;
}

fn member() -> Value {
    json!({ "status": 200, "body": { "state": "active", "user": { "login": "bob", "id": BOB } } })
}

fn github(answer: &Answer) -> HttpFake {
    github_where_bob_is_called(answer, "bob")
}

/// GitHub, where bob's account has the login `login` now.
fn github_where_bob_is_called(answer: &Answer, login: &str) -> HttpFake {
    let answer = answer.clone();
    let login = Arc::new(Mutex::new(login.to_owned()));

    client::fake()
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_reads_members_0123456789ab", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with("api.github.com/user/4242", move |_: &Asked| {
            client::response().json(json!({ "id": BOB, "login": login.lock().unwrap().clone() }))
        })
        .with(
            "api.github.com/orgs/moyn-dev/memberships/robert",
            json!({ "state": "active", "user": { "login": "robert", "id": BOB } }),
        )
        .with("api.github.com/orgs/moyn-dev/memberships/bob", move |_: &Asked| {
            let said = answer.lock().unwrap().clone();
            let mut response = client::response()
                .status(said["status"].as_u64().unwrap() as u16)
                .json(said["body"].clone());
            if said["rate_limited"] == true {
                response = response.header("x-ratelimit-remaining", "0");
            }
            response
        })
        .prevent_stray_requests()
}

fn asked(http: &HttpFake) -> usize {
    http.sent()
        .iter()
        .filter(|request| request.url().contains("/memberships/"))
        .count()
}

/// A route that asks GitHub nothing of its own: who the token is of.
async fn me(app: &Application, token: &str) -> laravel::testing::TestResponse {
    get(app, token, "/api/cli/me").await
}

#[laravel::test(app = live_kitchen)]
async fn github_is_asked_once_in_the_bound_and_plain_use_does_not_extend_the_answer(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_time();
    app_on_the_organization().await?;
    let (_, token) = bob().await?;
    let answer: Answer = Arc::new(Mutex::new(member()));
    let http = github(&answer);

    for _ in 0..5 {
        me(&app, &token).await.assert_ok();
    }
    assert_eq!(asked(&http), 1, "the first request asks, the next four do not");
    http.assert_sent(|request| {
        request.url().contains("/access_tokens")
            && String::from_utf8_lossy(request.body()).contains(r#"{"permissions":{"members":"read"}}"#)
    });

    app.travel(4.minutes());
    me(&app, &token).await.assert_ok();
    assert_eq!(asked(&http), 1, "four minutes after the answer it still counts");

    // Six minutes after the answer and two after the last use: a use that extended the answer
    // would ask nothing here.
    app.travel(2.minutes());
    me(&app, &token).await.assert_ok();
    assert_eq!(
        asked(&http),
        2,
        "the answer is five minutes old, so GitHub is asked again"
    );

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_person_who_left_is_cut_off_after_the_bound(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    app_on_the_organization().await?;
    let (user, token) = bob().await?;
    let answer: Answer = Arc::new(Mutex::new(member()));
    let http = github(&answer);
    me(&app, &token).await.assert_ok();

    says(&answer, json!({ "status": 404, "body": { "message": "Not Found" } }));
    app.travel(4.minutes());
    me(&app, &token).await.assert_ok();
    assert_eq!(asked(&http), 1, "within the bound the last answer counts");

    app.travel(2.minutes());
    me(&app, &token).await.assert_unauthorized();
    app.assert_database_count("cli_tokens", 0).await;

    // "Not a member" was not kept as an answer: he is back, signs in again, and is asked about.
    says(&answer, member());
    let again = "bobs-next-token";
    create!(CliToken {
        user_id: user.id,
        name: "sc again",
        token_hash: sha256(again),
        created_at: laravel::now(),
    })
    .await?;
    me(&app, again).await.assert_ok();
    assert_eq!(asked(&http), 3);

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_pending_member_and_a_login_that_is_another_accounts_now_are_no_members(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_time();
    app_on_the_organization().await?;
    let (user, token) = bob().await?;
    let answer: Answer = Arc::new(Mutex::new(json!({
        "status": 200,
        "body": { "state": "pending", "user": { "login": "bob", "id": BOB } },
    })));
    let _http = github(&answer);

    me(&app, &token).await.assert_unauthorized();
    app.assert_database_count("cli_tokens", 0).await;

    create!(CliToken {
        user_id: user.id,
        name: "sc again",
        token_hash: sha256("bobs-next-token"),
        created_at: laravel::now(),
    })
    .await?;
    says(
        &answer,
        json!({ "status": 200, "body": { "state": "active", "user": { "login": "bob", "id": 7 } } }),
    );
    me(&app, "bobs-next-token").await.assert_unauthorized();

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn while_github_cannot_be_asked_the_last_answer_serves_for_a_day_and_nothing_is_revoked(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_time();
    app_on_the_organization().await?;
    let (_, token) = bob().await?;
    let answer: Answer = Arc::new(Mutex::new(member()));
    let http = github(&answer);
    me(&app, &token).await.assert_ok();

    for failure in [
        json!({ "status": 503, "body": {} }),
        json!({ "status": 403, "body": { "message": "API rate limit exceeded" }, "rate_limited": true }),
        json!({ "status": 403, "body": { "message": "Resource not accessible by integration" } }),
        json!({ "status": 401, "body": { "message": "Bad credentials" } }),
    ] {
        says(&answer, failure.clone());
        app.travel(6.minutes());
        me(&app, &token).await.assert_ok();
        app.assert_database_count("cli_tokens", 1).await;
    }

    // An ask that failed is not repeated by the next request: each would wait for GitHub.
    let before = asked(&http);
    me(&app, &token).await.assert_ok();
    assert_eq!(asked(&http), before, "no second ask within a minute of a failed one");
    app.travel(61.seconds());
    me(&app, &token).await.assert_ok();
    assert_eq!(asked(&http), before + 1);

    app.travel(23.hours());
    me(&app, &token).await.assert_ok();

    app.travel(1.hour());
    let refused = me(&app, &token).await.assert_forbidden().json();
    let sentence = refused["error"].as_str().expect("a sentence for sc");
    assert!(
        sentence.contains("could not ask GitHub for 24 hours") && sentence.contains("bob"),
        "{sentence}"
    );
    app.assert_database_count("cli_tokens", 1).await;

    says(&answer, member());
    app.travel(61.seconds());
    me(&app, &token).await.assert_ok();

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_kitchen_with_nothing_to_ask_with_sends_sc_through_the_browser_after_a_day(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_time();
    let http = client::fake().prevent_stray_requests();
    let (user, token) = bob().await?;

    // Never confirmed and nothing to ask with: only bob's own GitHub token can answer.
    me(&app, &token)
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));

    // A sign-in or an approved CLI sign-in asked GitHub with his token and noted the answer.
    update!(User::query().filter(User::id.eq(user.id)) {
        membership_confirmed_at: laravel::now(),
    })
    .await?;
    me(&app, &token).await.assert_ok();
    app.travel(23.hours());
    me(&app, &token).await.assert_ok();

    app.travel(2.hours());
    me(&app, &token).await.assert_status(428);
    app.assert_database_count("cli_tokens", 1).await;
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn an_installation_without_leave_to_read_members_is_nothing_to_ask_with(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    github_app::stored_app().await?;
    for (id, account, permissions, suspended) in [
        (1_u64, ORG, json!({ "contents": "write" }), false),
        (2, ORG, github_app::granted(), true),
        (3, "another-org", github_app::granted(), false),
    ] {
        create!(GitHubInstallation {
            installation_id: id,
            account: account,
            repository_selection: RepositorySelection::All,
            permissions: (Permissions(serde_json::from_value(permissions).unwrap())),
            suspended: suspended,
        })
        .await?;
    }
    let (_, token) = bob().await?;

    me(&app, &token).await.assert_status(428);
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_member_who_renamed_their_account_is_asked_about_by_the_new_login_and_stays(
    app: Application,
) -> laravel::Result<()> {
    app_on_the_organization().await?;
    let (_, token) = bob().await?;
    // GitHub knows no `bob` any more, and the account 4242 is `robert`, a member.
    let answer: Answer = Arc::new(Mutex::new(json!({ "status": 404, "body": { "message": "Not Found" } })));
    let http = github_where_bob_is_called(&answer, "robert");

    me(&app, &token).await.assert_ok();
    app.assert_database_count("cli_tokens", 1).await;
    http.assert_sent(|request| request.url().ends_with("/orgs/moyn-dev/memberships/robert"));

    // The old login is somebody else's now, who is a member: that is not bob's membership.
    says(
        &answer,
        json!({ "status": 200, "body": { "state": "active", "user": { "login": "bob", "id": 7 } } }),
    );
    app.travel(6.minutes());
    me(&app, &token).await.assert_ok();

    Ok(())
}

#[laravel::test(app = live_kitchen)]
async fn a_token_of_the_apps_that_github_rejects_is_not_kept(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    app_on_the_organization().await?;
    let (_, token) = bob().await?;
    let answer: Answer = Arc::new(Mutex::new(member()));
    let http = github(&answer);
    me(&app, &token).await.assert_ok();
    let minted = || {
        http.sent()
            .iter()
            .filter(|request| request.url().contains("/access_tokens"))
            .count()
    };
    assert_eq!(minted(), 1);

    says(
        &answer,
        json!({ "status": 401, "body": { "message": "Bad credentials" } }),
    );
    app.travel(6.minutes());
    me(&app, &token).await.assert_ok();
    says(&answer, member());
    app.travel(61.seconds());
    me(&app, &token).await.assert_ok();

    assert_eq!(minted(), 2, "the rejected token was dropped and a new one minted");

    Ok(())
}

/// Simulated GitHub is told that the login left: a sign-in as a non-member, which is refused in
/// the web's sentence.
async fn leaves(app: &Application, login: &'static str) {
    let refused = sign_in(app, &Person::new(login).with("member", "false")).await;

    refused.assert_forbidden();
    assert!(
        refusal_reason(&refused).contains(&format!("{login} is not an active member of the {ORG} organization")),
        "the web's sentence"
    );
}

/// The reason on the page that refuses a sign-in.
fn refusal_reason(refused: &laravel::testing::TestResponse) -> String {
    let page = refused.assert_inertia();
    page.component("SignInRefused");

    page.prop("reason")
        .and_then(Value::as_str)
        .expect("a reason")
        .to_owned()
}

/// Every launcher-only route: none of them asks GitHub anything of its own.
const LAUNCHER_ONLY: &[(&str, &str)] = &[
    ("POST", "/api/cli/boxes/lena-kitchen-7/stop"),
    ("DELETE", "/api/cli/boxes/lena-kitchen-7"),
    ("POST", "/api/cli/boxes/lena-kitchen-7/pairing"),
    ("GET", "/api/cli/boxes/lena-kitchen-7/sessions"),
    ("GET", "/api/cli/archives/{archive}/download"),
    ("GET", "/api/cli/boxes"),
    ("GET", "/api/cli/jobs"),
    ("GET", "/api/cli/tokens"),
];

#[laravel::test(app = simulated_app)]
async fn a_person_who_left_is_refused_on_every_launcher_only_route_and_holds_nothing_after(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_time();
    let _disk = storage::fake("local");
    let _jobs = queue::fake();
    let machines: Machines = Default::default();
    machines.lock().unwrap().push("lena-kitchen-7".to_owned());
    let _processes = launch_project(&machines);
    let lena = Person::new("lena").writes("moyn-dev/kitchen");
    cli_token(&app, &lena).await;
    launched_box("lena", "kitchen", 7).await?;
    let archive = deleted_archive("lena", "kitchen", 8).await?;

    for (method, path) in LAUNCHER_ONLY {
        let path = path.replace("{archive}", &archive.id.to_string());
        let token = cli_token(&app, &lena).await;
        let other = cli_token(&app, &lena).await;
        leaves(&app, "lena").await;

        app.travel(4.minutes());
        get(&app, &token, "/api/cli/me").await.assert_ok();

        app.travel(2.minutes());
        let answer = call(&app, &token, method, &path, None).await;
        assert_eq!(answer.status().as_u16(), 401, "{method} {path} for a person who left");
        app.assert_database_count("cli_tokens", 0).await;
        for held in [&token, &other] {
            assert!(!grant_kept(held).await?, "a grant outlived {method} {path}");
            assert!(!read_copy_kept(held).await?);
        }
        get(&app, &other, "/api/cli/me").await.assert_unauthorized();
    }
    assert_eq!(
        Job::query().count().await?,
        1,
        "the launch's job: nothing was stopped or deleted"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_browser_session_of_a_person_who_left_approves_no_cli_sign_in(app: Application) -> laravel::Result<()> {
    let bob = Person::new("bob");
    let browser = sign_in(&app, &bob).await;
    let held = cli_token_approved_by(&app, &sign_in(&app, &bob).await).await;
    leaves(&app, "bob").await;

    let started = app
        .post("/api/cli/sign-ins")
        .json(json!({ "name": "sc after leaving" }))
        .await
        .assert_created()
        .json();
    let refused = app
        .post("/cli")
        .with_cookies_from(&browser)
        .form([("code", started["user_code"].as_str().unwrap())])
        .await;

    refused.assert_forbidden().assert_guest();
    assert!(refusal_reason(&refused).contains("bob is not an active member"));
    app.post("/api/cli/sign-ins/poll")
        .json(json!({ "secret": started["secret"] }))
        .await
        .assert_ok()
        .assert_json_path("state", "pending");
    // The approval revokes nothing: the guard does, when the token is next used past the bound.
    app.assert_database_count("cli_tokens", 1).await;
    app.travel(6.minutes());
    get(&app, &held, "/api/cli/me").await.assert_unauthorized();
    assert!(!grant_kept(&held).await?);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_sign_in_that_was_approved_and_not_collected_mints_no_token_after_the_cut_off(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_time();
    let bob = Person::new("bob");
    let token = cli_token(&app, &bob).await;
    let browser = sign_in(&app, &bob).await;
    let started = app
        .post("/api/cli/sign-ins")
        .json(json!({ "name": "sc on another machine" }))
        .await
        .assert_created()
        .json();
    app.post("/cli")
        .with_cookies_from(&browser)
        .form([("code", started["user_code"].as_str().unwrap())])
        .await
        .assert_ok();
    leaves(&app, "bob").await;

    app.travel(6.minutes());
    // Past the two minutes a CLI has to collect, so the approval is renewed in time first.
    update!(app::models::CliSignIn::query() {
        expires_at: laravel::time::Timestamp::from(laravel::now()) + 2.minutes(),
    })
    .await?;
    get(&app, &token, "/api/cli/me").await.assert_unauthorized();

    app.post("/api/cli/sign-ins/poll")
        .json(json!({ "secret": started["secret"] }))
        .await
        .assert_not_found();
    app.assert_database_count("cli_tokens", 0).await;
    app.assert_database_count("cli_sign_ins", 0).await;
    let sign_in_grant = format!("cli-grant:sign-in:{}", sha256(started["secret"].as_str().unwrap()));
    assert!(!laravel::cache::store("database")?.has(&sign_in_grant).await?);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_member_who_comes_back_signs_in_again(app: Application) {
    app.freeze_time();
    let bob = Person::new("bob");
    let token = cli_token(&app, &bob).await;
    leaves(&app, "bob").await;
    app.travel(6.minutes());
    get(&app, &token, "/api/cli/me").await.assert_unauthorized();

    let again = cli_token(&app, &bob).await;

    app.travel(6.minutes());
    get(&app, &again, "/api/cli/me").await.assert_ok();
}

/// Signing out is outside the guard: it needs the token alone, whatever GitHub says or fails to.
#[laravel::test(app = live_kitchen)]
async fn a_person_whose_membership_cannot_be_asked_about_still_signs_out(app: Application) -> laravel::Result<()> {
    let _http = client::fake().prevent_stray_requests();
    let (_, token) = bob().await?;
    me(&app, &token).await.assert_status(428);

    delete(&app, &token, "/api/cli/token").await.assert_no_content();

    app.assert_database_count("cli_tokens", 0).await;
    delete(&app, &token, "/api/cli/token").await.assert_unauthorized();

    Ok(())
}
