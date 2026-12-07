use app::models::GitHubApp;
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::support::*;

fn github() -> client::HttpFake {
    client::fake()
        .with(
            "api.github.com/app-manifests/*/conversions",
            client::response().status(201).json(conversion()),
        )
        .with(
            "github.com/login/oauth/access_token",
            json!({ "access_token": "ghu_alice", "refresh_token": "ghr_alice", "expires_in": 28800 }),
        )
        .with(
            "api.github.com/user/memberships/orgs/moyn-dev",
            json!({ "state": "active" }),
        )
        .with(
            "api.github.com/user",
            json!({ "id": 4242, "login": "alice", "name": "Alice Example" }),
        )
        .prevent_stray_requests()
}

#[laravel::test(app = fresh_kitchen)]
async fn the_operator_sets_up_the_app_and_then_signs_in_with_it(app: Application) -> laravel::Result<()> {
    let http = github();
    let link = setup_link(&app).await;

    let opened = app.get(&link).await;
    opened.assert_redirect_to("/setup/github-app");

    let page = app.get("/setup/github-app").with_cookies_from(&opened).await;
    let offer = page.assert_ok().assert_inertia();
    offer
        .component("GitHubApp/Setup")
        .equals("step", "offer")
        .equals("replaces", Value::Null);
    let action = offer.prop("action").and_then(Value::as_str).unwrap().to_owned();
    assert!(
        action.starts_with("https://github.com/organizations/moyn-dev/settings/apps/new?state="),
        "{action}"
    );
    let manifest: Value = serde_json::from_str(offer.prop("manifest").and_then(Value::as_str).unwrap())?;
    assert!(
        manifest["redirect_url"]
            .as_str()
            .unwrap()
            .ends_with("/setup/github-app/callback")
    );
    assert!(
        manifest["hook_attributes"]["url"]
            .as_str()
            .unwrap()
            .ends_with("/api/github/webhook")
    );
    assert!(
        manifest["callback_urls"][0]
            .as_str()
            .unwrap()
            .ends_with("/auth/github/callback")
    );
    assert_eq!(manifest["default_permissions"], granted());
    assert_eq!(manifest["default_events"], json!(["issues", "pull_request"]));
    assert_eq!(manifest["public"], json!(false));

    let created = app
        .get(format!(
            "/setup/github-app/callback?code=the-code&state={}",
            setup_state(&page)
        ))
        .with_cookies_from(&page)
        .await;
    created.assert_redirect_to("/setup/github-app");
    http.assert_sent(|request| {
        request.method() == "POST" && request.url() == "https://api.github.com/app-manifests/the-code/conversions"
    });

    let stored = GitHubApp::query().first().await?.expect("the App is stored");
    assert_eq!(stored.app_id, 9001);
    assert_eq!(stored.client_id, "Iv23-stored");
    assert_eq!(stored.client_secret.as_str(), CLIENT_SECRET);
    assert_eq!(stored.webhook_secret.as_str(), WEBHOOK_SECRET);
    assert_eq!(stored.private_key.as_str(), private_key());

    let done = app.get("/setup/github-app").with_cookies_from(&created).await;
    done.assert_ok()
        .assert_dont_see(CLIENT_SECRET)
        .assert_dont_see(WEBHOOK_SECRET)
        .assert_dont_see("PRIVATE KEY");
    done.assert_inertia()
        .component("GitHubApp/Setup")
        .equals("step", "created")
        .equals("app.name", "Kitchen moyn-dev")
        .equals(
            "install_url",
            "https://github.com/apps/kitchen-moyn-dev/installations/new",
        );

    let start = app.get("/auth/github/redirect").await;
    let location = start.header("location").expect("a redirect to GitHub").to_owned();
    assert!(
        location.starts_with("https://github.com/login/oauth/authorize?"),
        "{location}"
    );
    assert_eq!(parameter(&location, "client_id"), "Iv23-stored");
    app.get(format!(
        "/auth/github/callback?code=sign-in-code&state={}",
        parameter(&location, "state")
    ))
    .with_cookies_from(&start)
    .await
    .assert_redirect_to("/")
    .assert_authenticated();
    http.assert_sent(|request| {
        request.url() == "https://github.com/login/oauth/access_token"
            && request.data()["client_id"] == "Iv23-stored"
            && request.data()["client_secret"] == CLIENT_SECRET
            && request.data()["code"] == "sign-in-code"
    });

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn the_apps_secrets_are_not_readable_in_the_database(app: Application) -> laravel::Result<()> {
    stored_app().await?;

    let row = laravel::db::query!("SELECT client_secret, webhook_secret, private_key FROM github_apps")
        .select_one()
        .await?
        .expect("the App's row");
    for column in ["client_secret", "webhook_secret", "private_key"] {
        let kept: String = row.try_get(column)?;
        assert!(
            !kept.contains(CLIENT_SECRET) && !kept.contains(WEBHOOK_SECRET),
            "{column}: {kept}"
        );
        assert!(!kept.contains("PRIVATE KEY"), "{column}: {kept}");
    }
    drop(app);

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_stranger_without_the_link_cannot_set_up(app: Application) -> laravel::Result<()> {
    let http = github();
    let link = setup_link(&app).await;

    app.get("/setup/github-app").await.assert_forbidden();
    app.get("/setup/github-app?token=a-guess").await.assert_forbidden();
    app.get("/setup/github-app/callback?code=the-code&state=a-guess")
        .await
        .assert_forbidden();
    http.assert_nothing_sent();
    app.assert_database_count("github_apps", 0).await;

    // A wrong guess did not end the operator's link.
    app.get(&link).await.assert_redirect_to("/setup/github-app");

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn the_setup_link_works_once(app: Application) {
    let link = setup_link(&app).await;

    app.get(&link).await.assert_redirect_to("/setup/github-app");
    app.get(&link).await.assert_forbidden();
}

#[laravel::test(app = fresh_kitchen)]
async fn a_new_link_ends_the_one_before_it(app: Application) {
    let first = setup_link(&app).await;
    let second = setup_link(&app).await;

    app.get(&first).await.assert_forbidden();
    app.get(&second).await.assert_redirect_to("/setup/github-app");
}

#[laravel::test(app = fresh_kitchen)]
async fn the_link_and_its_session_stop_working_once_an_app_exists(app: Application) -> laravel::Result<()> {
    let http = github();
    let opened = app.get(&setup_link(&app).await).await;
    let awaiting = app.get("/setup/github-app").with_cookies_from(&opened).await;
    let state = setup_state(&awaiting);
    let open = app.get(&setup_link(&app).await).await;
    let unused = setup_link(&app).await;

    stored_app().await?;

    app.get(&unused).await.assert_forbidden();
    // A browser that had opened a link before the App existed.
    app.get("/setup/github-app")
        .with_cookies_from(&open)
        .await
        .assert_forbidden();
    // A browser that GitHub sends back after someone else finished the setup.
    app.get(format!("/setup/github-app/callback?code=the-code&state={state}"))
        .with_cookies_from(&awaiting)
        .await
        .assert_forbidden();
    http.assert_nothing_sent();
    app.assert_database_count("github_apps", 1).await;
    app.assert_database_has("github_apps", json!({ "slug": "kitchen-moyn-dev" }))
        .await;

    app.command("github-app:setup-link")
        .await
        .assert_successful()
        .assert_output_missing("/setup/github-app");

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_forged_or_replayed_state_creates_no_app(app: Application) {
    let http = github();
    let opened = app.get(&setup_link(&app).await).await;
    let page = app.get("/setup/github-app").with_cookies_from(&opened).await;
    let state = setup_state(&page);

    app.get("/setup/github-app/callback?code=the-code&state=forged")
        .with_cookies_from(&page)
        .await
        .assert_forbidden();
    // The forged attempt used the state up.
    app.get(format!("/setup/github-app/callback?code=the-code&state={state}"))
        .with_cookies_from(&page)
        .await
        .assert_forbidden();

    http.assert_nothing_sent();
    app.assert_database_count("github_apps", 0).await;
}

#[laravel::test(app = fresh_kitchen)]
async fn a_code_github_refuses_leaves_no_app_and_the_operator_may_try_again(app: Application) {
    let _http = client::fake()
        .with(
            "api.github.com/app-manifests/*/conversions",
            client::sequence()
                .push(client::response().status(404).json(json!({ "message": "Not Found" })))
                .push(client::response().status(201).json(conversion())),
        )
        .prevent_stray_requests();
    let opened = app.get(&setup_link(&app).await).await;
    let page = app.get("/setup/github-app").with_cookies_from(&opened).await;

    let refused = app
        .get(format!(
            "/setup/github-app/callback?code=old&state={}",
            setup_state(&page)
        ))
        .with_cookies_from(&page)
        .await;
    refused
        .assert_redirect_to("/setup/github-app")
        .assert_session_has("status", "GitHub did not hand over the App (HTTP 404). Try again.");
    app.assert_database_count("github_apps", 0).await;

    let again = app.get("/setup/github-app").with_cookies_from(&refused).await;
    again.assert_ok();
    app.get(format!(
        "/setup/github-app/callback?code=new&state={}",
        setup_state(&again)
    ))
    .with_cookies_from(&again)
    .await
    .assert_redirect_to("/setup/github-app");
    app.assert_database_count("github_apps", 1).await;
}

#[laravel::test(app = fresh_kitchen)]
async fn a_key_that_is_no_rsa_key_is_not_stored(app: Application) {
    let mut broken = conversion();
    broken["pem"] = json!("-----BEGIN RSA PRIVATE KEY-----\nbm90IGEga2V5\n-----END RSA PRIVATE KEY-----\n");
    let _http = client::fake()
        .with(
            "api.github.com/app-manifests/*/conversions",
            client::response().status(201).json(broken),
        )
        .prevent_stray_requests();
    let opened = app.get(&setup_link(&app).await).await;
    let page = app.get("/setup/github-app").with_cookies_from(&opened).await;

    app.get(format!(
        "/setup/github-app/callback?code=c&state={}",
        setup_state(&page)
    ))
    .with_cookies_from(&page)
    .await
    .assert_redirect_to("/setup/github-app");

    app.assert_database_count("github_apps", 0).await;
}

#[laravel::test(app = fresh_kitchen)]
async fn only_a_kitchen_admin_puts_a_new_app_in_place_of_the_stored_one(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let admin = person("alice").await?;
    let member = person("bob").await?;

    app.get("/setup/github-app?replace=true")
        .acting_as(&member)
        .await
        .assert_forbidden();

    let page = app.get("/setup/github-app?replace=true").acting_as(&admin).await;
    page.assert_ok()
        .assert_inertia()
        .component("GitHubApp/Setup")
        .equals("step", "offer")
        .equals("replaces", "Kitchen moyn-dev");

    let mut replacement = conversion();
    replacement["id"] = json!(9002);
    replacement["slug"] = json!("kitchen-two");
    let _http = client::fake()
        .with(
            "api.github.com/app-manifests/*/conversions",
            client::response().status(201).json(replacement),
        )
        .prevent_stray_requests();
    app.get(format!(
        "/setup/github-app/callback?code=c&state={}",
        setup_state(&page)
    ))
    .with_cookies_from(&page)
    .acting_as(&admin)
    .await
    .assert_redirect_to("/setup/github-app");
    app.assert_database_count("github_apps", 1).await;
    assert_eq!(app::actions::github_app::stored().await?.unwrap().app_id, 9002);

    Ok(())
}

fn configured_kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("GITHUB_CLIENT_ID", "Iv23-by-hand"),
            ("GITHUB_CLIENT_SECRET", "by-hand-secret"),
        ])
        .create()
}

#[laravel::test(app = configured_kitchen)]
async fn a_kitchen_deployed_with_a_client_id_gets_no_setup_link(app: Application) {
    app.command("github-app:setup-link")
        .await
        .assert_successful()
        .assert_output_missing("/setup/github-app");
}

/// What `sc-adm kitchen deploy` asks, to warn the operator of a Kitchen that launches no Box.
#[laravel::test(app = configured_kitchen)]
async fn a_kitchen_says_whether_it_can_give_a_box_a_token(app: Application) -> laravel::Result<()> {
    app.command("github-app:box-tokens")
        .await
        .assert_successful()
        .assert_output_contains("no-app");

    stored_app().await?;

    app.command("github-app:box-tokens")
        .await
        .assert_successful()
        .assert_output_contains("ready")
        .assert_output_missing("no-app");

    Ok(())
}

#[laravel::test(app = simulated_kitchen)]
async fn simulated_github_gives_a_box_a_token_without_an_app(app: Application) {
    app.command("github-app:box-tokens")
        .await
        .assert_successful()
        .assert_output_contains("ready");
}

fn simulated_kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", "simulate-me"),
        ])
        .create()
}

#[laravel::test(app = simulated_kitchen)]
async fn simulated_github_needs_no_app(app: Application) {
    app.command("github-app:setup-link")
        .await
        .assert_successful()
        .assert_output_missing("/setup/github-app");

    app.post("/auth/simulate")
        .form([("token", "simulate-me"), ("login", "alice")])
        .await
        .assert_redirect_to("/")
        .assert_authenticated();
}

#[laravel::test(app = fresh_kitchen)]
async fn opening_the_setup_page_again_keeps_the_first_form_working(app: Application) {
    let _http = github();
    let opened = app.get(&setup_link(&app).await).await;
    let first = app.get("/setup/github-app").with_cookies_from(&opened).await;
    let state = setup_state(&first);

    let again = app.get("/setup/github-app").with_cookies_from(&first).await;
    assert_eq!(setup_state(&again), state);

    app.get(format!("/setup/github-app/callback?code=the-code&state={state}"))
        .with_cookies_from(&again)
        .await
        .assert_redirect_to("/setup/github-app");
    app.assert_database_count("github_apps", 1).await;
}

#[laravel::test(app = fresh_kitchen)]
async fn the_pass_goes_to_a_new_session_not_to_the_one_the_browser_came_with(app: Application) {
    let planted = app.get("/").await;
    let link = setup_link(&app).await;

    app.get(&link)
        .with_cookies_from(&planted)
        .await
        .assert_redirect_to("/setup/github-app");

    app.get("/setup/github-app")
        .with_cookies_from(&planted)
        .await
        .assert_forbidden();
}

#[laravel::test(app = simulated_kitchen)]
async fn simulated_github_does_not_point_people_at_a_setup_link(app: Application) {
    app.get("/auth/github/redirect")
        .await
        .assert_redirect_to("/")
        .assert_session_has(
            "status",
            "This Kitchen runs with simulated GitHub and has no GitHub App to sign in with.",
        );
}
