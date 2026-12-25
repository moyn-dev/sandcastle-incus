use app::models::{BoxRecord, GitHubInstallation, Permissions, RepositoryNames, RepositorySelection};
use laravel::http::client;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::support::*;

fn github(installations: Value) -> client::HttpFake {
    github_with_app(json!({ "id": 9001, "permissions": granted() }), installations)
}

/// GitHub whose answer about the App (`GET /app`) is `app`: what the App asks for now, whatever it
/// asked for at registration, or an error.
fn github_with_app(app: impl Into<client::FakeHandler>, installations: Value) -> client::HttpFake {
    client::fake()
        .with("api.github.com/app", app)
        .with("api.github.com/app/installations?*", installations)
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_listing_0123456789abcdefgh", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/installation/repositories*",
            json!({ "total_count": 1, "repositories": [{ "full_name": "moyn-dev/kitchen" }] }),
        )
        .prevent_stray_requests()
}

async fn box_in(user_id: u64, machine: &str, repo: &str) -> laravel::Result<BoxRecord> {
    create!(BoxRecord {
        machine: machine,
        user_id: user_id,
        owner: "moyn-dev",
        repo: repo,
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
    })
    .await
}

#[laravel::test(app = fresh_kitchen)]
async fn an_admin_sees_the_app_where_it_is_installed_and_what_is_missing(app: Application) -> laravel::Result<()> {
    let _http = github(json!([{
        "id": 77,
        "account": { "login": "moyn-dev" },
        "repository_selection": "selected",
        "permissions": { "contents": "write", "issues": "read", "metadata": "read", "pull_requests": "write" },
        "suspended_at": null,
    }]));
    stored_app().await?;
    let alice = person("alice").await?;
    box_in(alice.id, "alice-kitchen", "kitchen").await?;
    box_in(alice.id, "alice-other", "other").await?;

    let page = app.get("/admin/github-app").acting_as(&alice).await;

    page.assert_ok()
        .assert_dont_see(CLIENT_SECRET)
        .assert_dont_see(WEBHOOK_SECRET)
        .assert_dont_see("PRIVATE KEY");
    page.assert_inertia()
        .component("GitHubApp/Show")
        .equals("sign_in", "stored")
        .equals("app.name", "Kitchen moyn-dev")
        .equals("app.client_id", "Iv23-stored")
        .equals(
            "app.install_url",
            "https://github.com/apps/kitchen-moyn-dev/installations/new",
        )
        .has_count("installations", 1)
        .equals("installations.0.account", "moyn-dev")
        .equals("installations.0.repositories", json!(["moyn-dev/kitchen"]))
        .equals("github_error", Value::Null)
        .equals(
            "missing",
            json!([
                "The installation on moyn-dev has not granted the permission issues: write. A Box's GitHub token needs it, so a Launch that needs it fails until it is granted. An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
                "The installation on moyn-dev has not granted the permission members: read. An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
                "The installation on moyn-dev has not granted the permission checks: read. Without it a pull request of a private repository there shows checks: none on its Box's card and in Warnings. An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
                "The installation on moyn-dev has not granted the permission statuses: read. Without it a pull request of a private repository there shows checks: none on its Box's card and in Warnings. An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
                "The installation on moyn-dev has not granted the permission packages: read. Without it a Box's token pulls no private container image of the owner, and a repository whose kitchen-setup.toml says packages = \"read\" does not launch. An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
                "The App is not installed on moyn-dev/other, which has a Box.",
            ]),
        );

    Ok(())
}

/// The permissions of an App registered before the manifest asked for the checks.
fn without_checks() -> Value {
    let mut before = granted();
    before
        .as_object_mut()
        .unwrap()
        .retain(|name, _| name != "checks" && name != "statuses");
    before
}

/// An App registered before the manifest asked for the checks, installed on moyn-dev without them.
async fn an_app_registered_before_the_checks(app: impl Into<client::FakeHandler>) -> laravel::Result<client::HttpFake> {
    let http = github_with_app(
        app,
        json!([{
            "id": 77,
            "account": { "login": "moyn-dev" },
            "repository_selection": "selected",
            "permissions": without_checks(),
            "suspended_at": null,
        }]),
    );
    let mut stored = stored_app().await?;
    update!(stored {
        permissions: Permissions(serde_json::from_value(without_checks()).unwrap())
    })
    .await?;

    Ok(http)
}

/// While the App itself does not ask for the checks, there is nothing an installation can accept:
/// the page sends the App's owner to edit the App, and no installation owner to accept.
#[laravel::test(app = fresh_kitchen)]
async fn an_app_that_does_not_ask_for_the_checks_yet_is_edited_first(app: Application) -> laravel::Result<()> {
    let _http = an_app_registered_before_the_checks(json!({ "id": 9001, "permissions": without_checks() })).await?;
    let alice = person("alice").await?;
    box_in(alice.id, "alice-kitchen", "kitchen").await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals(
            "missing",
            json!([
                "The App does not ask for the permission checks: read yet, so no installation can grant it, and a pull request of a private repository shows checks: none on its Box's card and in Warnings. The App's owner adds it at https://github.com/organizations/moyn-dev/settings/apps/kitchen-moyn-dev/permissions (Repository permissions: Checks and Commit statuses, Read-only), and then an owner of each account the App is installed on accepts it.",
                "The App does not ask for the permission statuses: read yet, so no installation can grant it, and a pull request of a private repository shows checks: none on its Box's card and in Warnings. The App's owner adds it at https://github.com/organizations/moyn-dev/settings/apps/kitchen-moyn-dev/permissions (Repository permissions: Checks and Commit statuses, Read-only), and then an owner of each account the App is installed on accepts it.",
            ]),
        );

    Ok(())
}

/// The stored permissions are GitHub's answer at registration. Once the owner added the checks on
/// GitHub, the App asks for them and the page sends each installation's owner to accept them.
#[laravel::test(app = fresh_kitchen)]
async fn an_app_registered_before_the_checks_that_asks_for_them_now_is_accepted_by_its_installations(
    app: Application,
) -> laravel::Result<()> {
    let _http = an_app_registered_before_the_checks(json!({ "id": 9001, "permissions": granted() })).await?;
    let alice = person("alice").await?;
    box_in(alice.id, "alice-kitchen", "kitchen").await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals(
            "missing",
            json!([
                "The installation on moyn-dev has not granted the permission checks: read. Without it a pull request of a private repository there shows checks: none on its Box's card and in Warnings. An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
                "The installation on moyn-dev has not granted the permission statuses: read. Without it a pull request of a private repository there shows checks: none on its Box's card and in Warnings. An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
            ]),
        );

    Ok(())
}

/// When GitHub does not say what the App asks for now, the stored permissions do not judge the
/// checks, and each installation's line names both steps in order.
#[laravel::test(app = fresh_kitchen)]
async fn when_github_does_not_say_what_the_app_asks_for_both_steps_are_named(app: Application) -> laravel::Result<()> {
    let _http = an_app_registered_before_the_checks(502).await?;
    let alice = person("alice").await?;
    box_in(alice.id, "alice-kitchen", "kitchen").await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals(
            "missing",
            json!([
                "The installation on moyn-dev has not granted the permission checks: read. Without it a pull request of a private repository there shows checks: none on its Box's card and in Warnings. If the App does not ask for it yet, its owner first adds it at https://github.com/organizations/moyn-dev/settings/apps/kitchen-moyn-dev/permissions. Then an owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
                "The installation on moyn-dev has not granted the permission statuses: read. Without it a pull request of a private repository there shows checks: none on its Box's card and in Warnings. If the App does not ask for it yet, its owner first adds it at https://github.com/organizations/moyn-dev/settings/apps/kitchen-moyn-dev/permissions. Then an owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77.",
            ]),
        );

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn an_app_installed_nowhere_is_named_as_missing(app: Application) -> laravel::Result<()> {
    let _http = github(json!([]));
    stored_app().await?;
    let alice = person("alice").await?;
    create!(GitHubInstallation {
        installation_id: 55_u64,
        account: "moyn-dev",
        repository_selection: RepositorySelection::All,
        permissions: (Permissions::default()),
        suspended: false,
    })
    .await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .has_count("installations", 0)
        .equals("missing", json!(["The App is not installed on moyn-dev."]));
    // GitHub no longer lists the installation, so its record is gone.
    app.assert_database_count("github_installations", 0).await;

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn when_github_does_not_answer_the_page_shows_what_the_webhooks_last_said(
    app: Application,
) -> laravel::Result<()> {
    let _http = client::fake()
        .with("api.github.com/app/installations?*", 502)
        .prevent_stray_requests();
    stored_app().await?;
    let alice = person("alice").await?;
    create!(GitHubInstallation {
        installation_id: 77_u64,
        account: "moyn-dev",
        repository_selection: RepositorySelection::Selected,
        repositories: Some(RepositoryNames(vec!["moyn-dev/kitchen".to_owned()])),
        permissions: (Permissions(serde_json::from_value(granted()).unwrap())),
        suspended: false,
    })
    .await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("installations.0.account", "moyn-dev")
        .equals(
            "github_error",
            "GitHub did not answer, so this is what its webhooks last said.",
        )
        .equals("missing", json!([]));

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn the_status_is_for_kitchen_admins(app: Application) -> laravel::Result<()> {
    let http = github(json!([]));
    stored_app().await?;
    let bob = person("bob").await?;

    app.get("/admin/github-app").acting_as(&bob).await.assert_forbidden();
    app.get("/admin/github-app").await.assert_redirect_to("/");

    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn a_kitchen_without_an_app_says_what_is_missing(app: Application) -> laravel::Result<()> {
    let alice = person("alice").await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("sign_in", "missing")
        .equals("app", Value::Null)
        .equals(
            "missing",
            json!(["The Kitchen has no GitHub App, so nobody can sign in."]),
        );

    Ok(())
}

/// The owner's decision on #296: the second identity is accepted and not hidden.
#[laravel::test(app = fresh_kitchen)]
async fn the_page_says_what_a_boxs_token_means_for_required_reviews(app: Application) -> laravel::Result<()> {
    let _http = github(json!([]));
    stored_app().await?;
    let alice = person("alice").await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals(
            "reviews",
            "A pull request opened from a Box is authored by this App, not by the person who launched the Box. So where a branch requires one approval, that person can approve and merge it alone, and a Box can approve its launcher's own pull request. To prevent that, require two approvals or a review from a code owner on the branch. GitHub documents no setting that leaves an App's approval out.",
        )
        .etc();

    Ok(())
}

#[laravel::test(app = hand_registered_kitchen)]
async fn a_kitchen_with_a_client_given_at_deploy_and_no_app_is_told_that_it_launches_no_box(
    app: Application,
) -> laravel::Result<()> {
    let alice = person("alice").await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("sign_in", "configured")
        .equals("app", Value::Null)
        .equals(
            "missing",
            json!([
                "The Kitchen signs people in with the client ID and secret given at deploy and has no GitHub App of its own, so it launches no Box: a Box gets its GitHub token from the App. Set the App up at /setup/github-app."
            ]),
        );

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn an_installation_without_a_token_keeps_its_list_and_a_person_is_not_asked_for_members(
    app: Application,
) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([
                {
                    "id": 77,
                    "account": { "login": "moyn-dev" },
                    "repository_selection": "selected",
                    "permissions": { "checks": "read", "contents": "write", "metadata": "read", "members": "read", "packages": "read", "pull_requests": "write", "statuses": "read" },
                    "suspended_at": null,
                },
                {
                    "id": 78,
                    "account": { "login": "alice" },
                    "repository_selection": "all",
                    "permissions": { "checks": "read", "contents": "write", "issues": "write", "metadata": "read", "packages": "read", "pull_requests": "write", "statuses": "read" },
                    "suspended_at": null,
                },
            ]),
        )
        // GitHub gives no token with a permission the installation has not granted.
        .with("api.github.com/app/installations/77/access_tokens", 422)
        .prevent_stray_requests();
    stored_app().await?;
    let alice = person("alice").await?;
    box_in(alice.id, "alice-kitchen", "kitchen").await?;
    create!(GitHubInstallation {
        installation_id: 77_u64,
        account: "moyn-dev",
        repository_selection: RepositorySelection::Selected,
        repositories: Some(RepositoryNames(vec!["moyn-dev/kitchen".to_owned()])),
        permissions: (Permissions(Default::default())),
        suspended: false,
    })
    .await?;

    let page = app.get("/admin/github-app").acting_as(&alice).await;

    page.assert_ok()
        .assert_inertia()
        .equals("installations.0.repositories", json!(["moyn-dev/kitchen"]))
        .equals("installations.1.missing_permissions", json!([]))
        .equals(
            "missing",
            json!(["The installation on moyn-dev has not granted the permission issues: write. A Box's GitHub token needs it, so a Launch that needs it fails until it is granted. An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77."]),
        );

    Ok(())
}

/// A Kitchen with a page that puts a GitHub token into the admin's session, as a sign-in does.
fn kitchen_with_a_token_page() -> Application {
    async fn hold(user: laravel::auth::Authenticated<app::models::User>, session: Session) -> laravel::Result<String> {
        let token = laravel::auth::social::Token {
            access: "ghu_alice".to_owned(),
            refresh: None,
            expires_at: None,
            scopes: Vec::new(),
        };
        app::actions::github::remember_token(&session, &user, token)?;

        Ok("held".to_owned())
    }

    app::testing::configure()
        .with_envs([("KITCHEN_GITHUB_ORG", ORG), ("KITCHEN_ADMINS", "alice")])
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/probe/hold", hold);
            });
        })
        .create()
}

#[laravel::test(app = kitchen_with_a_token_page)]
async fn an_admin_is_not_told_the_names_of_repositories_they_cannot_read(app: Application) -> laravel::Result<()> {
    let _http = github(json!([{
        "id": 77,
        "account": { "login": "moyn-dev" },
        "repository_selection": "selected",
        "permissions": granted(),
        "suspended_at": null,
    }]))
    .with(
        "api.github.com/repos/moyn-dev/open",
        json!({ "permissions": { "pull": true } }),
    )
    .with("api.github.com/repos/moyn-dev/hidden", 404)
    // It is asked about last: after an answer GitHub fails to give, the page asks no more.
    .with("api.github.com/repos/moyn-dev/unanswered", 502);
    stored_app().await?;
    let alice = person("alice").await?;
    let bob = person("bob").await?;
    box_in(bob.id, "bob-open", "open").await?;
    box_in(bob.id, "bob-hidden", "hidden").await?;

    let without_token = app.get("/admin/github-app").acting_as(&alice).await;
    without_token
        .assert_dont_see("moyn-dev/open")
        .assert_dont_see("moyn-dev/hidden");
    without_token.assert_inertia().equals(
        "missing",
        json!([
            "GitHub could not be asked what you can read, so some repositories that have a Box and lack the App are not named."
        ]),
    );

    box_in(bob.id, "bob-unanswered", "unanswered").await?;
    let held = app.get("/probe/hold").acting_as(&alice).await;
    let with_token = app
        .get("/admin/github-app")
        .acting_as(&alice)
        .with_cookies_from(&held)
        .await;
    with_token
        .assert_dont_see("moyn-dev/hidden")
        .assert_dont_see("moyn-dev/unanswered");
    with_token.assert_inertia().equals(
        "missing",
        json!([
            "The App is not installed on moyn-dev/open, which has a Box.",
            "The App is not installed on 1 more of the repositories that have a Box. You cannot read them on GitHub, so they are not named.",
            "GitHub could not be asked what you can read, so some repositories that have a Box and lack the App are not named.",
        ]),
    );

    Ok(())
}

#[laravel::test(app = kitchen_with_a_token_page)]
async fn an_installations_repositories_are_named_only_to_an_admin_who_can_read_them(
    app: Application,
) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{
                "id": 77,
                "account": { "login": "moyn-dev" },
                "repository_selection": "selected",
                "permissions": granted(),
                "suspended_at": null,
            }]),
        )
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_listing_0123456789abcdefgh", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/installation/repositories*",
            json!({ "total_count": 4, "repositories": [
                { "full_name": "moyn-dev/kitchen" },
                { "full_name": "moyn-dev/open" },
                { "full_name": "moyn-dev/hidden" },
                { "full_name": "moyn-dev/down" },
            ] }),
        )
        .with(
            "api.github.com/repos/moyn-dev/open",
            json!({ "permissions": { "pull": true } }),
        )
        .with("api.github.com/repos/moyn-dev/hidden", 404)
        .with("api.github.com/repos/moyn-dev/down", 502)
        .prevent_stray_requests();
    stored_app().await?;
    let alice = person("alice").await?;
    box_in(alice.id, "alice-kitchen", "Kitchen").await?;

    let without_token = app.get("/admin/github-app").acting_as(&alice).await;
    without_token
        .assert_dont_see("moyn-dev/open")
        .assert_dont_see("moyn-dev/hidden")
        .assert_dont_see("moyn-dev/down");
    without_token
        .assert_inertia()
        .equals("installations.0.repositories", json!(["moyn-dev/kitchen"]))
        .equals("installations.0.repositories_not_named", 3)
        .etc();

    let held = app.get("/probe/hold").acting_as(&alice).await;
    let with_token = app
        .get("/admin/github-app")
        .acting_as(&alice)
        .with_cookies_from(&held)
        .await;
    with_token
        .assert_dont_see("moyn-dev/hidden")
        .assert_dont_see("moyn-dev/down");
    with_token
        .assert_inertia()
        .equals(
            "installations.0.repositories",
            json!(["moyn-dev/kitchen", "moyn-dev/open"]),
        )
        .equals("installations.0.repositories_not_named", 2)
        .etc();

    Ok(())
}

/// An installation on forty selected repositories, `moyn-dev/r00` to `r39`, and what GitHub says
/// when asked whether alice can read one of them.
fn forty_repositories(repository: impl Into<client::FakeHandler>) -> client::HttpFake {
    let names: Vec<Value> = (0..40)
        .map(|n| json!({ "full_name": format!("moyn-dev/r{n:02}") }))
        .collect();

    client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{
                "id": 77,
                "account": { "login": "moyn-dev" },
                "repository_selection": "selected",
                "permissions": granted(),
                "suspended_at": null,
            }]),
        )
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_listing_0123456789abcdefgh", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with(
            "api.github.com/installation/repositories*",
            json!({ "total_count": 40, "repositories": names }),
        )
        .with("api.github.com/repos/moyn-dev/*", repository)
        .prevent_stray_requests()
}

fn asked_about_a_repository(http: &client::HttpFake) -> usize {
    http.sent()
        .iter()
        .filter(|request| request.url().contains("/repos/"))
        .count()
}

#[laravel::test(app = kitchen_with_a_token_page)]
async fn the_page_asks_github_about_a_bounded_number_of_repositories(app: Application) -> laravel::Result<()> {
    let http = forty_repositories(json!({ "permissions": { "pull": true } }));
    stored_app().await?;
    let alice = person("alice").await?;
    box_in(alice.id, "alice-r39", "r39").await?;
    box_in(alice.id, "alice-apart", "apart").await?;
    let bob = person("bob").await?;
    for n in 0..30 {
        box_in(bob.id, &format!("bob-u{n:02}"), &format!("u{n:02}")).await?;
    }
    let held = app.get("/probe/hold").acting_as(&alice).await;

    let page = app
        .get("/admin/github-app")
        .acting_as(&alice)
        .with_cookies_from(&held)
        .await;

    assert_eq!(asked_about_a_repository(&http), 25);
    let props = page.assert_inertia();
    let named: Vec<&str> = props
        .prop("installations.0.repositories")
        .and_then(Value::as_array)
        .expect("the names")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        named.contains(&"moyn-dev/r39"),
        "her own Box's repository is named without asking: {named:?}"
    );
    let not_named = props
        .prop("installations.0.repositories_not_named")
        .and_then(Value::as_u64)
        .expect("the count");
    assert_eq!(named.len() as u64 + not_named, 40);
    let missing = props.prop("missing").expect("what is missing").to_string();
    assert!(
        missing.contains("The App is not installed on moyn-dev/apart, which has a Box."),
        "{missing}"
    );
    assert!(missing.contains("GitHub was not asked about"), "{missing}");

    Ok(())
}

#[laravel::test(app = kitchen_with_a_token_page)]
async fn the_page_stops_asking_github_after_its_first_error(app: Application) -> laravel::Result<()> {
    let http = forty_repositories(502);
    stored_app().await?;
    let alice = person("alice").await?;
    box_in(alice.id, "alice-r39", "r39").await?;
    let bob = person("bob").await?;
    box_in(bob.id, "bob-u00", "u00").await?;
    let held = app.get("/probe/hold").acting_as(&alice).await;

    let page = app
        .get("/admin/github-app")
        .acting_as(&alice)
        .with_cookies_from(&held)
        .await;

    assert_eq!(asked_about_a_repository(&http), 1);
    page.assert_inertia()
        .equals("installations.0.repositories", json!(["moyn-dev/r39"]))
        .equals("installations.0.repositories_not_named", 39)
        .etc();

    Ok(())
}

/// A Kitchen that signs people in with a GitHub App given at deploy, with a page that puts a
/// GitHub token of that App into the admin's session, as a sign-in does.
fn hand_registered_kitchen_with_a_token_page() -> Application {
    async fn hold(user: laravel::auth::Authenticated<app::models::User>, session: Session) -> laravel::Result<String> {
        let token = laravel::auth::social::Token {
            access: "ghu_alice_by_hand".to_owned(),
            refresh: None,
            expires_at: None,
            scopes: Vec::new(),
        };
        app::actions::github::remember_token(&session, &user, token)?;

        Ok("held".to_owned())
    }

    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_ADMINS", "alice"),
            ("GITHUB_CLIENT_ID", "Iv23-by-hand"),
            ("GITHUB_CLIENT_SECRET", "by-hand-secret"),
        ])
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/probe/hold", hold);
            });
        })
        .create()
}

/// The cards and the background refresh read a pull request with people's sign-in tokens, which
/// read with the sign-in App's permissions. The Kitchen's own App granting the checks is not
/// enough: the page names the sign-in App's installations that lack them.
#[laravel::test(app = hand_registered_kitchen_with_a_token_page)]
async fn a_sign_in_app_given_at_deploy_without_the_checks_is_named(app: Application) -> laravel::Result<()> {
    let http = github(json!([{
        "id": 77,
        "account": { "login": "moyn-dev" },
        "repository_selection": "all",
        "permissions": granted(),
        "suspended_at": null,
    }]))
    .with(
        "api.github.com/user/installations?*",
        json!({ "total_count": 1, "installations": [{
            "id": 501,
            "account": { "login": "moyn-dev" },
            "permissions": { "contents": "read", "metadata": "read", "statuses": "read" },
        }] }),
    );
    stored_app().await?;
    let alice = person("alice").await?;

    let held = app.get("/probe/hold").acting_as(&alice).await;
    app.get("/admin/github-app")
        .acting_as(&alice)
        .with_cookies_from(&held)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("sign_in", "configured")
        .equals(
            "missing",
            json!([
                "The sign-in App given at deploy (client ID Iv23-by-hand) has not been granted the permission checks: read on moyn-dev. The Box cards and the background refresh read a pull request's checks with people's sign-in tokens, so a pull request of a private repository there shows checks: none. Its owner adds them on GitHub (the App's settings, Permissions & events, Repository permissions: Checks and Commit statuses, Read-only), and then an owner of each account it is installed on accepts them."
            ]),
        );
    let asked = http
        .sent()
        .into_iter()
        .find(|request| request.url().contains("/user/installations"))
        .expect("the page asks GitHub about the sign-in App with the admin's token");
    assert_eq!(asked.header("authorization"), Some("Bearer ghu_alice_by_hand"));

    Ok(())
}

/// Without a token of the sign-in App, the page cannot read what that App grants, and says so.
#[laravel::test(app = hand_registered_kitchen_with_a_token_page)]
async fn a_sign_in_app_whose_permissions_cannot_be_read_is_named_with_what_it_needs(
    app: Application,
) -> laravel::Result<()> {
    let _http = github(json!([]));
    stored_app().await?;
    let alice = person("alice").await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals(
            "missing",
            json!([
                "The App is not installed on moyn-dev.",
                "People sign in with the GitHub App given at deploy (client ID Iv23-by-hand), and the Box cards and the background refresh read a pull request's checks with their sign-in tokens, so that App needs checks: read and statuses: read too. The Kitchen could not read what it grants with your GitHub token: sign out and in again, or check it on GitHub. Without them a pull request of a private repository shows checks: none. Its owner adds them on GitHub (the App's settings, Permissions & events, Repository permissions: Checks and Commit statuses, Read-only), and then an owner of each account it is installed on accepts them.",
            ]),
        );

    Ok(())
}
