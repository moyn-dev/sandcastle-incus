//! The App on any owner (#407, slice 3): public under `network` admission, installations on
//! organizations and on personal accounts told apart by GitHub's `account.type`, and the status
//! page that says where an owner accepts a permission and how an admin makes the App public.

use app::actions::github_app;
use app::models::{AccountType, GitHubInstallation, Permissions, RepositorySelection};
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::Value;

use crate::support::*;

fn network_kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_ADMINS", "alice"),
            ("KITCHEN_ADMISSION", "network"),
        ])
        .create()
}

/// Everything a Box needs, without `members: read`.
fn box_granted() -> Value {
    json!({ "checks": "read", "contents": "write", "issues": "write", "metadata": "read", "packages": "read", "pull_requests": "write", "statuses": "read" })
}

/// An installation on every repository of `login`, of GitHub's `kind`, `None` for an answer
/// without `type`.
fn installation(id: u64, login: &str, kind: Option<&str>, permissions: Value) -> Value {
    let mut account = json!({ "login": login });
    if let Some(kind) = kind {
        account["type"] = json!(kind);
    }

    json!({ "id": id, "account": account, "repository_selection": "all", "permissions": permissions, "suspended_at": null })
}

fn github(installations: Value) -> client::HttpFake {
    client::fake()
        .with("api.github.com/app/installations?*", installations)
        .prevent_stray_requests()
}

#[laravel::test(app = network_kitchen)]
async fn a_network_kitchen_asks_github_for_a_public_app(_app: Application) -> laravel::Result<()> {
    assert_eq!(github_app::manifest()["public"], json!(true));

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn an_organization_kitchen_asks_github_for_a_private_app(_app: Application) -> laravel::Result<()> {
    assert_eq!(github_app::manifest()["public"], json!(false));

    Ok(())
}

#[laravel::test(app = network_kitchen)]
async fn each_installation_says_where_its_owner_accepts_a_permission_by_its_account_type(
    app: Application,
) -> laravel::Result<()> {
    let mut packages_missing = box_granted();
    packages_missing.as_object_mut().unwrap().remove("packages");
    let _http = github(json!([
        installation(77, "moyn-dev", Some("Organization"), packages_missing.clone()),
        installation(78, "lena", Some("User"), packages_missing),
    ]));
    stored_app().await?;
    let alice = person("alice").await?;

    let page = app.get("/admin/github-app").acting_as(&alice).await;

    let without_packages = " Without it a Box's token pulls no private container image of the owner, and a repository whose kitchen-setup.toml says packages = \"read\" does not launch.";
    page.assert_ok()
        .assert_inertia()
        .equals("installations.0.account", "moyn-dev")
        .equals("installations.0.account_type", "organization")
        .equals("installations.1.account", "lena")
        .equals("installations.1.account_type", "user")
        .equals(
            "missing",
            json!([
                format!("The installation on moyn-dev has not granted the permission packages: read.{without_packages} An owner of moyn-dev accepts it at https://github.com/organizations/moyn-dev/settings/installations/77."),
                format!("The installation on lena has not granted the permission packages: read.{without_packages} lena accepts it on their own account at https://github.com/settings/installations/78."),
            ]),
        );
    let types: Vec<(String, Option<AccountType>)> = GitHubInstallation::all()
        .await?
        .into_iter()
        .map(|installation| (installation.account, installation.account_type))
        .collect();
    assert_eq!(
        types,
        [
            ("moyn-dev".to_owned(), Some(AccountType::Organization)),
            ("lena".to_owned(), Some(AccountType::User)),
        ]
    );

    Ok(())
}

/// A row recorded before the column has no type until GitHub is asked again: it counts as the
/// organization's when it is on `KITCHEN_GITHUB_ORG`, as every row did before.
#[laravel::test(app = fresh_kitchen)]
async fn a_row_without_an_account_type_is_the_organizations_only_on_the_kitchens_organization(
    _app: Application,
) -> laravel::Result<()> {
    let row = |id: u64, account: &str| {
        create!(GitHubInstallation {
            installation_id: id,
            account: account,
            repository_selection: RepositorySelection::All,
            permissions: (Permissions::default()),
            suspended: false,
        })
    };
    let on_org = row(55, "moyn-dev").await?;
    let elsewhere = row(56, "acme").await?;

    assert_eq!(on_org.account_type, None);
    assert_eq!(
        github_app::accept_url(&on_org),
        "https://github.com/organizations/moyn-dev/settings/installations/55"
    );
    assert_eq!(
        github_app::accept_url(&elsewhere),
        "https://github.com/settings/installations/56"
    );

    Ok(())
}

/// A sync that learns a row's type stores it, and an answer without `type` keeps what is known.
#[laravel::test(app = fresh_kitchen)]
async fn a_sync_records_the_account_type_and_an_answer_without_one_keeps_it(app: Application) -> laravel::Result<()> {
    stored_app().await?;
    let alice = person("alice").await?;

    {
        let _http = github(json!([installation(77, "moyn-dev", Some("Organization"), granted())]));
        app.get("/admin/github-app").acting_as(&alice).await.assert_ok();
    }
    let _http = github(json!([installation(77, "moyn-dev", None, granted())]));
    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("installations.0.account_type", "organization")
        .etc();

    Ok(())
}

#[laravel::test(app = network_kitchen)]
async fn a_network_kitchen_says_how_to_make_the_app_public_and_where_to_install_it(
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
        .equals("admission", "network")
        .equals(
            "make_public.url",
            "https://github.com/organizations/moyn-dev/settings/apps/kitchen-moyn-dev/advanced",
        )
        .equals(
            "make_public.sentence",
            "Any GitHub account installs the App only when it is public. A new App is created public under network admission; an App created before stays private until its owner makes it public: App settings → Advanced → Make public, at https://github.com/organizations/moyn-dev/settings/apps/kitchen-moyn-dev/advanced. GitHub's API does not say whether an App is public, so this shows for every App.",
        )
        .equals(
            "missing",
            json!(["The App is installed on no account yet. An owner of an organization, or a person on their own account, installs it at https://github.com/apps/kitchen-moyn-dev/installations/new."]),
        );

    Ok(())
}

/// The App's owner is a person when its installation on that account says so.
#[laravel::test(app = network_kitchen)]
async fn an_app_a_person_owns_is_made_public_in_their_own_settings(app: Application) -> laravel::Result<()> {
    let _http = github(json!([installation(77, "moyn-dev", Some("User"), box_granted())]));
    stored_app().await?;
    let alice = person("alice").await?;

    app.get("/admin/github-app")
        .acting_as(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals(
            "make_public.url",
            "https://github.com/settings/apps/kitchen-moyn-dev/advanced",
        )
        .equals("missing", json!([]))
        .etc();

    Ok(())
}

#[laravel::test(app = fresh_kitchen)]
async fn an_organization_kitchen_has_no_make_public_hint(app: Application) -> laravel::Result<()> {
    let _http = github(json!([installation(77, "moyn-dev", Some("Organization"), granted())]));
    stored_app().await?;
    let alice = person("alice").await?;

    let page = app.get("/admin/github-app").acting_as(&alice).await;

    page.assert_ok().assert_inertia().missing("make_public").etc();

    Ok(())
}
