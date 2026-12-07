use app::actions::github::{self, GitHubTokenNeeded, Repository, RepositoryAccess};
use app::models::{KitchenPolicy, User};
use laravel::auth::social::Token;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;

fn token() -> Token {
    Token {
        access: "ghu_alice".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    }
}

fn kitchen() -> Repository {
    "moyn-dev/kitchen".parse().unwrap()
}

#[laravel::test]
async fn a_reader_can_read_but_cannot_write_and_is_not_admin(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            json!({ "full_name": "moyn-dev/kitchen", "permissions": { "admin": false, "push": false, "pull": true } }),
        )
        .prevent_stray_requests();

    assert!(github::can_read(&token(), &kitchen()).await?);
    assert!(!github::can_write(&token(), &kitchen()).await?);
    assert!(!github::is_admin(&token(), &kitchen()).await?);
    http.assert_sent(|request| {
        request.url() == "https://api.github.com/repos/moyn-dev/kitchen"
            && request.has_header("authorization", "Bearer ghu_alice")
    });

    Ok(())
}

#[laravel::test]
async fn whoever_may_push_or_maintain_or_administer_can_write(_app: Application) -> laravel::Result<()> {
    for (permissions, access) in [
        (json!({ "pull": true, "push": true }), RepositoryAccess::Write),
        (json!({ "pull": true, "maintain": true }), RepositoryAccess::Write),
        (json!({ "pull": true, "admin": true }), RepositoryAccess::Admin),
    ] {
        let _http = client::fake()
            .with(
                "api.github.com/repos/moyn-dev/kitchen",
                json!({ "permissions": permissions }),
            )
            .prevent_stray_requests();

        assert_eq!(github::repository_access(&token(), &kitchen()).await?, access);
        assert!(github::can_write(&token(), &kitchen()).await?);
    }

    Ok(())
}

#[laravel::test]
async fn a_repository_without_permissions_in_the_answer_is_read_only(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", json!({}))
        .prevent_stray_requests();

    assert!(github::can_read(&token(), &kitchen()).await?);
    assert!(!github::can_write(&token(), &kitchen()).await?);

    Ok(())
}

#[laravel::test]
async fn an_admin_is_an_admin(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            json!({ "permissions": { "admin": true } }),
        )
        .prevent_stray_requests();

    assert_eq!(
        github::repository_access(&token(), &kitchen()).await?,
        RepositoryAccess::Admin
    );

    Ok(())
}

#[laravel::test]
async fn a_repository_github_hides_is_not_readable(_app: Application) -> laravel::Result<()> {
    for status in [404_u16, 403] {
        let _http = client::fake()
            .with("api.github.com/repos/moyn-dev/kitchen", status)
            .prevent_stray_requests();

        assert!(!github::can_read(&token(), &kitchen()).await?, "HTTP {status}");
    }

    Ok(())
}

#[laravel::test]
async fn a_token_github_no_longer_accepts_needs_a_new_sign_in(_app: Application) {
    let _http = client::fake().with("api.github.com/repos/moyn-dev/kitchen", 401);

    let error = github::can_read(&token(), &kitchen()).await.unwrap_err();

    assert!(error.downcast_ref::<GitHubTokenNeeded>().is_some(), "{error}");
}

#[laravel::test]
async fn a_github_outage_or_rate_limit_is_an_error_not_a_refusal(_app: Application) {
    for answer in [
        client::response().status(502),
        client::response().status(403).header("x-ratelimit-remaining", "0"),
        client::response().status(403).header("retry-after", "60"),
    ] {
        let _http = client::fake().with("api.github.com/repos/moyn-dev/kitchen", answer);

        assert!(github::can_read(&token(), &kitchen()).await.is_err());
        assert!(github::can_write(&token(), &kitchen()).await.is_err());
    }
}

#[laravel::test]
async fn an_issue_exists_when_github_shows_it(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/7",
            json!({ "number": 7, "title": "Box" }),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/issues/8", 404)
        .prevent_stray_requests();

    assert!(github::issue_exists(&token(), &kitchen(), 7).await?);
    assert!(!github::issue_exists(&token(), &kitchen(), 8).await?);

    Ok(())
}

fn enterprise_app() -> Application {
    app::testing::configure()
        .with_env("GITHUB_URL", "https://ghe.example.com")
        .create()
}

#[laravel::test(app = enterprise_app)]
async fn an_enterprise_server_is_asked_at_its_own_api(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with("*", json!({ "permissions": { "admin": false } }));

    github::can_read(&token(), &kitchen()).await?;

    http.assert_sent(|request| request.url() == "https://ghe.example.com/api/v3/repos/moyn-dev/kitchen");

    Ok(())
}

fn api_url_app() -> Application {
    app::testing::configure()
        .with_env("KITCHEN_GITHUB_API_URL", "http://127.0.0.1:9999/api/")
        .create()
}

#[laravel::test(app = api_url_app)]
async fn the_api_url_is_configuration(_app: Application) -> laravel::Result<()> {
    let http = client::fake().with("*", json!({}));

    github::can_read(&token(), &kitchen()).await?;

    http.assert_sent(|request| request.url() == "http://127.0.0.1:9999/api/repos/moyn-dev/kitchen");

    Ok(())
}

#[test]
fn a_repository_name_is_owner_and_name() {
    assert_eq!(
        "moyn-dev/kitchen".parse::<Repository>().unwrap().to_string(),
        "moyn-dev/kitchen"
    );
    for invalid in [
        "kitchen",
        "moyn-dev/",
        "/kitchen",
        "moyn-dev/kitchen/issues",
        "../kitchen",
        "moyn dev/kitchen",
    ] {
        assert!(invalid.parse::<Repository>().is_err(), "{invalid}");
    }
}

fn admins_app() -> Application {
    app::testing::configure()
        .with_env("KITCHEN_ADMINS", "Alice, bob")
        .create()
}

#[laravel::test(app = admins_app)]
async fn kitchen_admins_are_the_configured_logins(_app: Application) -> laravel::Result<()> {
    let alice = create!(User::factory() { login: "alice" }).await?;
    let carol = create!(User::factory() { login: "carol" }).await?;

    assert!(alice.authorize(KitchenPolicy::administer, ()).await.is_ok());
    assert!(carol.authorize(KitchenPolicy::administer, ()).await.is_err());

    Ok(())
}

/// Which failures of a question asked with a person's own token nobody who asks can bring on.
/// `actions::membership` lets the last yes count for its ceiling only for these.
#[laravel::test]
async fn only_a_server_error_or_no_response_is_an_outage(_app: Application) -> laravel::Result<()> {
    let rate_limited = || client::response().status(403).header("x-ratelimit-remaining", "0");
    let asked = async |github: client::FakeHandler| {
        let _http = client::fake()
            .with("api.github.com/user/memberships/orgs/moyn-dev", github)
            .prevent_stray_requests();

        github::membership(&token(), "moyn-dev")
            .await
            .expect_err("GitHub gave no answer")
    };

    for status in [500_u16, 502, 503, 504] {
        assert!(github::is_outage(&asked(status.into()).await), "HTTP {status}");
    }
    assert!(github::is_outage(&asked(client::failed_connection()).await));

    for status in [400_u16, 401, 409, 422, 429] {
        assert!(!github::is_outage(&asked(status.into()).await), "HTTP {status}");
    }
    assert!(!github::is_outage(&asked(rate_limited().into()).await));
    assert!(!github::is_outage(&asked("not JSON".into()).await));

    Ok(())
}

/// A request that times out, against a listener that accepts and never answers.
#[laravel::test]
async fn a_timeout_is_an_outage(_app: Application) -> laravel::Result<()> {
    let silent = std::net::TcpListener::bind("127.0.0.1:0")?;
    let timed_out = client::get(format!("http://{}/", silent.local_addr()?))
        .timeout(200.milliseconds())
        .await
        .expect_err("nothing answers");

    assert!(timed_out.is_timeout(), "{timed_out}");
    assert!(github::is_outage(&timed_out.into()));

    Ok(())
}
