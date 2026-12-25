use app::actions::github::Repository;
use app::actions::github_app::{self, AppUnavailable, TargetStatus};
use app::models::{GitHubInstallation, Permissions, RepositorySelection, TargetState};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use laravel::http::client;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaKeyPair, UnparsedPublicKey};
use serde_json::Value;

use crate::support::*;

/// Where the stored App is installed, as a refusal names it (#407).
const INSTALL_URL: &str = "https://github.com/apps/kitchen-moyn-dev/installations/new";

fn repository() -> Repository {
    "moyn-dev/kitchen".parse().unwrap()
}

fn installations(selection: &str) -> Value {
    json!([{
        "id": 77,
        "account": { "login": "moyn-dev" },
        "repository_selection": selection,
        "permissions": granted(),
        "suspended_at": null,
    }])
}

fn github() -> client::HttpFake {
    client::fake()
        .with("api.github.com/app/installations?*", installations("all"))
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_the_apps_own_0123456789abcd", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/5",
            json!({ "number": 5, "title": "Make it shine", "state": "closed" }),
        )
        .prevent_stray_requests()
}

/// Whether `jwt` was signed with the test run's private key, and its claims.
fn verified_claims(jwt: &str) -> Option<Value> {
    let der = STANDARD
        .decode(
            private_key()
                .lines()
                .filter(|line| !line.starts_with("-----"))
                .collect::<String>(),
        )
        .unwrap();
    let key = RsaKeyPair::from_der(&der).unwrap();
    let (signed, signature) = jwt.rsplit_once('.')?;
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key.public().as_ref())
        .verify(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).ok()?)
        .ok()?;
    let (header, claims) = signed.split_once('.')?;
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
    if header["alg"] != "RS256" {
        return None;
    }

    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).ok()?).ok()
}

#[laravel::test(app = fresh_kitchen)]
async fn a_read_without_a_person_uses_a_read_only_token_the_app_minted(_app: Application) -> laravel::Result<()> {
    let http = github();
    stored_app().await?;

    let status = github_app::target_status(&repository(), 5).await?;

    assert_eq!(
        status,
        Ok(Some(TargetStatus {
            title: "Make it shine".to_owned(),
            state: TargetState::Closed,
        }))
    );
    http.assert_sent(|request| {
        if !request.url().ends_with("/app/installations/77/access_tokens") {
            return false;
        }
        let Some(claims) = request
            .header("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .and_then(verified_claims)
        else {
            return false;
        };
        let now = laravel::now().timestamp().as_second();
        let (iat, exp) = (claims["iat"].as_i64().unwrap(), claims["exp"].as_i64().unwrap());

        claims["iss"] == "9001"
            && iat <= now
            && exp > now
            && exp - iat <= 600
            && request.data()["repositories"] == json!(["kitchen"])
            && request.data()["permissions"]
                == json!({ "checks": "read", "contents": "read", "issues": "read", "metadata": "read", "pull_requests": "read", "statuses": "read" })
    });
    http.assert_sent(|request| {
        request.url().ends_with("/repos/moyn-dev/kitchen/issues/5")
            && request.has_header("authorization", "Bearer ghs_the_apps_own_0123456789abcd")
    });

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn the_token_is_minted_once_while_it_lasts(_app: Application) -> laravel::Result<()> {
    let http = github();
    stored_app().await?;

    github_app::target_status(&repository(), 5).await?.unwrap();
    github_app::target_status(&repository(), 5).await?.unwrap();

    let minted = http
        .sent()
        .iter()
        .filter(|request| request.url().ends_with("/access_tokens"))
        .count();
    assert_eq!(minted, 1);

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_merged_pull_request_and_a_missing_number_are_told_apart(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("api.github.com/app/installations?*", installations("all"))
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_the_apps_own_0123456789abcd", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/9",
            json!({
                "number": 9,
                "title": "Merged work",
                "state": "closed",
                "pull_request": { "merged_at": "2026-12-04T10:00:00Z" },
            }),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/issues/404", 404)
        .prevent_stray_requests();
    stored_app().await?;

    let merged = github_app::target_status(&repository(), 9).await?.unwrap().unwrap();
    assert_eq!(merged.state, TargetState::Merged);
    assert_eq!(github_app::target_status(&repository(), 404).await?, Ok(None));

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn without_an_app_or_an_installation_there_is_no_token(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/app/installations?*", json!([]))
        .prevent_stray_requests();

    assert_eq!(
        github_app::target_status(&repository(), 5).await?,
        Err(AppUnavailable::NoApp)
    );
    http.assert_nothing_sent();

    stored_app().await?;
    assert_eq!(
        github_app::target_status(&repository(), 5).await?,
        Err(AppUnavailable::NotInstalled {
            repository: repository(),
            install_url: INSTALL_URL.to_owned(),
        })
    );

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_repository_the_installation_was_not_given_gets_no_token(_app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/app/installations?*", installations("selected"))
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_listing_0123456789abcdefgh", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/installation/repositories*",
            json!({ "total_count": 1, "repositories": [{ "full_name": "moyn-dev/other" }] }),
        )
        .prevent_stray_requests();
    stored_app().await?;

    assert_eq!(
        github_app::target_status(&repository(), 5).await?,
        Err(AppUnavailable::NotInstalled {
            repository: repository(),
            install_url: INSTALL_URL.to_owned(),
        })
    );
    assert!(
        !http.sent().iter().any(|request| request.url().contains("/repos/")),
        "nothing was read from the repository"
    );

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn what_a_person_does_uses_their_own_token_and_never_the_apps(app: Application) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with("api.github.com/user", json!({ "id": 4242, "login": "alice" }))
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/5",
            json!({ "number": 5, "title": "Make it shine", "state": "open" }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            json!({ "permissions": { "admin": false } }),
        )
        .prevent_stray_requests();
    stored_app().await?;
    let start = app.get("/auth/github/redirect").await;
    let state = parameter(start.header("location").unwrap(), "state");
    let signed_in = app
        .get(format!("/auth/github/callback?code=c&state={state}"))
        .with_cookies_from(&start)
        .await;

    app.get("/moyn-dev/kitchen/issues/5")
        .with_cookies_from(&signed_in)
        .await
        .assert_ok();

    for request in http.sent() {
        if request.url().starts_with("https://api.github.com/") {
            assert_eq!(
                request.header("authorization"),
                Some("Bearer ghu_alice"),
                "{}",
                request.url()
            );
        }
        assert!(!request.url().contains("/app/"), "{}", request.url());
    }
    assert!(
        http.sent()
            .iter()
            .any(|request| request.url().ends_with("/repos/moyn-dev/kitchen/issues/5"))
    );

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn the_command_prints_what_the_apps_token_reads(app: Application) -> laravel::Result<()> {
    let _http = github();

    app.command("github-app:target-state moyn-dev/kitchen 5")
        .await
        .assert_failed()
        .assert_output_missing("closed");

    stored_app().await?;
    app.command("github-app:target-state moyn-dev/kitchen 5")
        .await
        .assert_successful()
        .assert_output_contains("closed Make it shine");

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_kept_token_is_not_handed_out_once_the_installation_is_suspended(_app: Application) -> laravel::Result<()> {
    let http = github();
    stored_app().await?;
    github_app::target_status(&repository(), 5).await?.unwrap();

    let mut installation = GitHubInstallation::first_where(GitHubInstallation::installation_id.eq(77_u64))
        .await?
        .unwrap();
    update!(installation { suspended: true }).await?;
    drop(http);
    let http = client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{
                "id": 77,
                "account": { "login": "moyn-dev" },
                "repository_selection": "all",
                "permissions": granted(),
                "suspended_at": "2026-12-04T10:00:00Z",
            }]),
        )
        .prevent_stray_requests();

    assert_eq!(
        github_app::target_status(&repository(), 5).await?,
        Err(AppUnavailable::NotInstalled {
            repository: repository(),
            install_url: INSTALL_URL.to_owned(),
        })
    );
    assert!(!http.sent().iter().any(|request| request.url().contains("/repos/")));

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_record_github_no_longer_agrees_with_is_repaired_before_the_answer_is_no(
    _app: Application,
) -> laravel::Result<()> {
    let http = client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{
                "id": 78,
                "account": { "login": "moyn-dev" },
                "repository_selection": "all",
                "permissions": granted(),
                "suspended_at": null,
            }]),
        )
        .with("api.github.com/app/installations/77/access_tokens", 404)
        .with(
            "api.github.com/app/installations/78/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_the_new_installation", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/issues/5",
            json!({ "number": 5, "title": "Make it shine", "state": "open" }),
        )
        .prevent_stray_requests();
    stored_app().await?;
    create!(GitHubInstallation {
        installation_id: 77_u64,
        account: "moyn-dev",
        repository_selection: RepositorySelection::All,
        permissions: (Permissions(serde_json::from_value(granted()).unwrap())),
        suspended: false,
    })
    .await?;

    let status = github_app::target_status(&repository(), 5).await?.unwrap().unwrap();

    assert_eq!(status.state, TargetState::Open);
    http.assert_sent(|request| {
        request.url().ends_with("/repos/moyn-dev/kitchen/issues/5")
            && request.has_header("authorization", "Bearer ghs_the_new_installation")
    });

    Ok(())
}
