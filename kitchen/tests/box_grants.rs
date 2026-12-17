//! `POST /api/github-token/grants`: a Box asks for one more token, for one repository, with
//! permissions its repository's default branch approves in `[[github.grants]]` (#435). GitHub is
//! `client::fake()`, or simulated GitHub where a test says so.

mod support;

use app::actions::github::RepositoryAccess;
use app::actions::launch::Siblings;
use app::actions::{box_github, github};
use app::models::{BoxRecord, User};
use laravel::http::client;
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use support::github_app::*;

const SECRET: &str = "kitchen_box_TheBoxsOwnRenewalSecret0123456789";
const BOB: u64 = 1001;

/// The default branch of `moyn-dev/kitchen` approves `workflows: write` on the Box's own
/// repository and nothing else.
const OWN_WORKFLOWS: &str = "[[github.grants]]\nrepository = \"kitchen\"\npermissions = [\"workflows:write\"]\n";

/// It approves `workflows: write` on the sibling `moyn-dev/studio` too.
const STUDIO_WORKFLOWS: &str = "[[github.grants]]\nrepository = \"kitchen\"\npermissions = [\"workflows:write\"]\n\n\
     [[github.grants]]\nrepository = \"moyn-dev/studio\"\npermissions = [\"workflows:write\"]\n";

fn app_kitchen() -> Application {
    app::testing::configure()
        .with_envs([("KITCHEN_GITHUB_ORG", "moyn-dev")])
        .create()
}

fn launcher_kitchen() -> Application {
    app::testing::configure()
        .with_envs([("KITCHEN_GITHUB_ORG", "moyn-dev"), ("KITCHEN_BOX_TOKEN", "launcher")])
        .create()
}

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", "e2e-shared-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .create()
}

fn hash(secret: &str) -> String {
    Sha256::digest(secret)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Everything the manifest asks for, and `workflows: write`.
fn granted_with_workflows() -> Value {
    let mut permissions = granted();
    permissions["workflows"] = json!("write");

    permissions
}

/// bob's Box for `moyn-dev/kitchen`, bob confirmed a member just now.
async fn bobs_box() -> laravel::Result<BoxRecord> {
    let bob = create!(User::factory() {
        login: "bob",
        github_id: BOB,
        membership_confirmed_at: laravel::now(),
    })
    .await?;

    create!(BoxRecord {
        machine: "bob-kitchen",
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "repo",
        branch: "main",
        launched_at: laravel::now(),
        github_renewal_hash: hash(SECRET),
        github_repository_id: REPOSITORY_ID,
    })
    .await
}

/// bob's Box, which asked for a sibling repository at its Launch, so only bob reaches it.
async fn bobs_box_alone() -> laravel::Result<BoxRecord> {
    let record = bobs_box().await?;
    box_github::note_asked(&record, &Siblings::of(&["studio"])?).await?;

    Ok(record)
}

/// GitHub where `moyn-dev/kitchen`'s default branch has `kitchen_setup` (none: `404`), and bob
/// has `access` on `moyn-dev/kitchen` and `moyn-dev/studio`.
fn github(kitchen_setup: Option<&'static str>, access: &str) -> client::HttpFake {
    let file = match kitchen_setup {
        Some(text) => client::response().status(200).body(text),
        None => client::response().status(404),
    };
    client::fake()
        .with(
            MINT_PATH,
            mints_among(&[(REPOSITORY_ID, "moyn-dev/kitchen"), (STUDIO_ID, "moyn-dev/studio")]),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            a_repository(REPOSITORY_ID, "moyn-dev/kitchen", access),
        )
        .with(
            "api.github.com/repos/moyn-dev/studio",
            a_repository(STUDIO_ID, "moyn-dev/studio", access),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            file,
        )
        .with(PERMISSION_PATH, may(access, "bob", BOB))
        .with(
            "api.github.com/repos/moyn-dev/studio/collaborators/bob/permission",
            may(access, "bob", BOB),
        )
        .prevent_stray_requests()
}

async fn ask(app: &Application, repository: &str, permissions: &str) -> TestResponse {
    ask_with(app, SECRET, repository, permissions).await
}

async fn ask_with(app: &Application, secret: &str, repository: &str, permissions: &str) -> TestResponse {
    app.post("/api/github-token/grants")
        .form([
            ("secret", secret),
            ("repository", repository),
            ("permissions", permissions),
        ])
        .await
}

/// Whether a request is a mint for the repositories `ids` that asks for `permissions`.
fn is_mint(request: &client::Request, ids: Value, permissions: Value) -> bool {
    let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();

    request.url().ends_with("/access_tokens") && body["repository_ids"] == ids && body["permissions"] == permissions
}

/// Whether a request is a mint for the asked repository with more than metadata: a grant's token.
fn mints_a_grant_for(request: &client::Request, id: u64) -> bool {
    let body: Value = serde_json::from_slice(request.body()).unwrap_or_default();

    request.url().ends_with("/access_tokens")
        && body["repository_ids"] == json!([id])
        && body["permissions"].get("workflows").is_some()
}

#[laravel::test(app = app_kitchen)]
async fn an_approved_ask_for_workflows_on_the_boxs_own_repository_gets_a_token_for_it_alone(
    app: Application,
) -> laravel::Result<()> {
    let http = github(Some(OWN_WORKFLOWS), "write");
    installed(granted_with_workflows()).await?;
    bobs_box().await?;

    ask(&app, "kitchen", "workflows:write")
        .await
        .assert_ok()
        .assert_see(&format!(
            "access_token={BOX_TOKEN}\nexpires_at=4070908800\nrepository=moyn-dev/kitchen\n\
         permissions=contents:write workflows:write\n"
        ));

    http.assert_sent(|request| {
        is_mint(
            request,
            json!([REPOSITORY_ID]),
            json!({ "contents": "write", "workflows": "write", "metadata": "read" }),
        )
    });
    // The file was read with a token for the Box's repository alone, that only reads.
    http.assert_sent(|request| {
        is_mint(
            request,
            json!([REPOSITORY_ID]),
            json!({ "contents": "read", "metadata": "read" }),
        )
    });

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn an_approved_ask_for_a_sibling_on_a_box_its_launcher_alone_reaches_gets_a_token_for_that_sibling(
    app: Application,
) -> laravel::Result<()> {
    let http = github(Some(STUDIO_WORKFLOWS), "write");
    installed(granted_with_workflows()).await?;
    bobs_box_alone().await?;

    ask(&app, "studio", "workflows:write")
        .await
        .assert_ok()
        .assert_see("\nrepository=moyn-dev/studio\npermissions=contents:write workflows:write\n");

    http.assert_sent(|request| mints_a_grant_for(request, STUDIO_ID));
    http.assert_not_sent(|request| mints_a_grant_for(request, REPOSITORY_ID));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_sibling_the_default_branch_does_not_list_is_refused_with_the_entry_to_add(
    app: Application,
) -> laravel::Result<()> {
    let http = github(Some(OWN_WORKFLOWS), "write");
    installed(granted_with_workflows()).await?;
    bobs_box_alone().await?;

    ask(&app, "studio", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("The default branch of moyn-dev/kitchen does not approve workflows:write on moyn-dev/studio")
        .assert_see("[[github.grants]]\nrepository = \"studio\"\npermissions = [\"workflows:write\"]\n");

    http.assert_not_sent(|request| mints_a_grant_for(request, STUDIO_ID));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_repository_without_grants_approves_nothing(app: Application) -> laravel::Result<()> {
    let http = github(None, "write");
    installed(granted_with_workflows()).await?;
    bobs_box().await?;

    ask(&app, "kitchen", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("[[github.grants]]\nrepository = \"kitchen\"\npermissions = [\"workflows:write\"]\n");

    http.assert_not_sent(|request| mints_a_grant_for(request, REPOSITORY_ID));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_grant_needs_its_permissions_to_cover_the_ask(app: Application) -> laravel::Result<()> {
    let _http = github(
        Some("[[github.grants]]\nrepository = \"kitchen\"\npermissions = [\"actions:read\"]\n"),
        "write",
    );
    installed(granted_with_workflows()).await?;
    bobs_box().await?;

    ask(&app, "kitchen", "actions:write")
        .await
        .assert_forbidden()
        .assert_see("permissions = [\"actions:write\"]");

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_listed_grant_gives_nothing_where_the_launcher_only_reads(app: Application) -> laravel::Result<()> {
    let http = github(Some(STUDIO_WORKFLOWS), "read");
    installed(granted_with_workflows()).await?;
    bobs_box_alone().await?;

    ask(&app, "studio", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("bob cannot write to moyn-dev/studio on GitHub now");

    http.assert_not_sent(|request| mints_a_grant_for(request, STUDIO_ID));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_box_others_reach_gets_no_token_for_another_repository(app: Application) -> laravel::Result<()> {
    let http = github(Some(STUDIO_WORKFLOWS), "write");
    installed(granted_with_workflows()).await?;
    bobs_box().await?;

    ask(&app, "studio", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("only a Box that its launcher alone reaches may hold a token for another repository")
        .assert_see("[github] repositories");

    // Refused before the default branch was read.
    http.assert_not_sent(|request| request.url().ends_with("/contents/kitchen-setup.toml"));
    http.assert_not_sent(|request| mints_a_grant_for(request, STUDIO_ID));

    Ok(())
}

#[laravel::test(app = launcher_kitchen)]
async fn a_box_with_its_launchers_token_gets_no_grant_in_launcher_mode(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let record = bobs_box().await?;
    box_github::note_launcher_token(&record).await?;

    ask(&app, "kitchen", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("Grants are not available in launcher mode");
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_permission_a_grant_may_not_give_is_a_malformed_ask(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    installed(granted_with_workflows()).await?;
    bobs_box().await?;

    ask(&app, "kitchen", "contents:write administration:write")
        .await
        .assert_status(400)
        .assert_see("'administration:write' names no permission a grant may give, which are contents, pull_requests, issues, workflows, actions, checks, statuses");
    ask(&app, "kitchen", "").await.assert_status(400);
    ask(&app, "moyn-dev/kitchen/x", "contents:read")
        .await
        .assert_status(400);
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn an_installation_without_workflows_says_where_to_accept_it(app: Application) -> laravel::Result<()> {
    let http = github(Some(OWN_WORKFLOWS), "write").with(
        "api.github.com/app/installations?*",
        json!([{ "id": 77, "account": { "login": "moyn-dev" }, "repository_selection": "all", "permissions": granted(), "suspended_at": null }]),
    );
    installed(granted()).await?;
    bobs_box().await?;

    ask(&app, "kitchen", "workflows:write")
        .await
        .assert_status(503)
        .assert_see("has not granted workflows: write")
        .assert_see("https://github.com/organizations/moyn-dev/settings/installations/77")
        .assert_see("a Kitchen admin adds it to the App on GitHub first");

    http.assert_not_sent(|request| mints_a_grant_for(request, REPOSITORY_ID));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn an_unknown_secret_gets_no_grant(app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    bobs_box().await?;

    ask_with(&app, "kitchen_box_NotTheBoxsSecret", "kitchen", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("The Kitchen knows no Box with this renewal secret.");
    app.post("/api/github-token/grants")
        .form([("repository", "kitchen"), ("permissions", "workflows:write")])
        .await
        .assert_status(400);
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn simulated_github_approves_from_the_launchers_kitchen_setup(app: Application) -> laravel::Result<()> {
    bobs_box_alone().await?;
    github::set_simulated_kitchen_setup("bob", Some(STUDIO_WORKFLOWS)).await?;
    github::set_simulated_access("bob", &"moyn-dev/studio".parse()?, RepositoryAccess::Write).await?;

    let answer = ask(&app, "studio", "workflows:write").await;
    let body = answer.assert_ok().text().to_owned();
    assert!(body.starts_with("access_token=ghs_"), "{body}");
    assert!(
        body.ends_with("\nrepository=moyn-dev/studio\npermissions=contents:write workflows:write\n"),
        "{body}"
    );

    ask(&app, "docs", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("repository = \"docs\"");

    github::set_simulated_access("bob", &"moyn-dev/studio".parse()?, RepositoryAccess::Read).await?;
    ask(&app, "studio", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("bob cannot write to moyn-dev/studio");

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_grant_under_a_name_github_follows_to_the_asked_repository_approves_it(
    app: Application,
) -> laravel::Result<()> {
    let http = github(
        Some("[[github.grants]]\nrepository = \"studio-old\"\npermissions = [\"workflows:write\"]\n"),
        "write",
    )
    .with(
        "api.github.com/repos/moyn-dev/studio-old",
        a_repository(STUDIO_ID, "moyn-dev/studio", "write"),
    );
    installed(granted_with_workflows()).await?;
    bobs_box_alone().await?;

    ask(&app, "studio", "workflows:write").await.assert_ok();

    http.assert_sent(|request| mints_a_grant_for(request, STUDIO_ID));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn a_default_branch_file_the_kitchen_refuses_approves_nothing(app: Application) -> laravel::Result<()> {
    let http = github(
        Some("[[github.grants]]\nrepository = \"kitchen\"\npermissions = [\"administration:write\"]\n"),
        "write",
    );
    installed(granted_with_workflows()).await?;
    bobs_box().await?;

    ask(&app, "kitchen", "workflows:write")
        .await
        .assert_forbidden()
        .assert_see("is refused, so it approves no grant: [[github.grants]] kitchen: 'administration:write'");

    http.assert_not_sent(|request| mints_a_grant_for(request, REPOSITORY_ID));

    Ok(())
}
