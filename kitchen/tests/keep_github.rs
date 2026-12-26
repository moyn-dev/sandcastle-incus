//! What Keep this asks GitHub (#613, ADR-0008 decisions 22, 23 and 28): whether a repository is
//! private, the repository by its id, its refs, and the two tokens of the App for it alone,
//! from GitHub (`client::fake()`) and from simulated GitHub.

mod support;

use app::actions::github::{self, GitRef, Repository};
use app::actions::github_app::{BoxRepository, GrantPermissions, GrantSource};
use app::models::User;
use laravel::auth::social::Token;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::json;
use support::github_app::*;

const KEPT_ID: u64 = 8100;
const SIMULATE_TOKEN: &str = "e2e-shared-secret";

fn app_kitchen() -> Application {
    app::testing::configure()
        .with_envs([("KITCHEN_GITHUB_ORG", "moyn-dev")])
        .create()
}

fn simulated_kitchen() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .create()
}

fn kept() -> Repository {
    "moyn-dev/kept".parse().unwrap()
}

fn persons_token() -> Token {
    Token {
        access: "gho_PersonsOwnSignInToken0123456789abcd".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    }
}

async fn bob() -> laravel::Result<User> {
    create!(User::factory() {
        login: "bob",
        github_id: 1001_u64,
        membership_confirmed_at: laravel::now(),
    })
    .await
}

fn the_kept_repository(private: bool) -> serde_json::Value {
    json!({ "id": KEPT_ID, "full_name": "moyn-dev/kept", "created_at": "2026-12-26T00:00:00Z", "private": private,
        "permissions": { "admin": true, "maintain": true, "push": true, "pull": true } })
}

#[laravel::test(app = app_kitchen)]
async fn github_says_whether_a_repository_is_private(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(
            "api.github.com/repos/moyn-dev/kept",
            client::response().json(the_kept_repository(true)),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            client::response().json(a_writer()),
        );

    let (kept_one, _) = github::resolve(&persons_token(), &kept()).await?.expect("found");
    assert!(kept_one.is_private());
    assert_eq!(kept_one.id(), KEPT_ID);
    // An answer without the field is a public repository.
    let (public, _) = github::resolve(&persons_token(), &"moyn-dev/kitchen".parse()?)
        .await?
        .expect("found");
    assert!(!public.is_private());

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn the_apps_read_token_finds_the_repository_by_id_and_an_empty_one_has_no_refs(
    _app: Application,
) -> laravel::Result<()> {
    let http = client::fake()
        .with(MINT_PATH, mints(KEPT_ID, "moyn-dev/kept"))
        .with(
            &format!("api.github.com/repositories/{KEPT_ID}"),
            client::response().json(the_kept_repository(true)),
        )
        .with(
            "api.github.com/repos/moyn-dev/kept/git/matching-refs/heads",
            client::response()
                .status(409)
                .json(json!({ "message": "Git Repository is empty." })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kept/git/matching-refs/tags",
            client::response()
                .status(409)
                .json(json!({ "message": "Git Repository is empty." })),
        )
        .prevent_stray_requests();
    installed(granted()).await?;
    let source = GrantSource::new(&bob().await?).await?;
    let name = kept();

    let read = source
        .mint(
            BoxRepository {
                id: KEPT_ID,
                name: &name,
            },
            &GrantPermissions::parse(["contents:read"]).unwrap(),
        )
        .await?
        .expect("minted");
    let found = source.repository_by_id(&read.token, KEPT_ID).await?.expect("found");
    assert_eq!(found.repository().to_string(), "moyn-dev/kept");
    assert!(found.is_private());
    assert_eq!(source.refs(&read.token, &name).await?, Vec::<GitRef>::new());

    http.assert_sent(|request| is_box_mint(request, KEPT_ID, &json!({ "contents": "read", "metadata": "read" })));

    Ok(())
}

#[laravel::test(app = app_kitchen)]
async fn refs_are_every_branch_and_tag_with_the_object_github_names(_app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with(MINT_PATH, mints(KEPT_ID, "moyn-dev/kept"))
        .with(
            "api.github.com/repos/moyn-dev/kept/git/matching-refs/heads",
            client::response().json(json!([
                { "ref": "refs/heads/main", "object": { "sha": "1111111111111111111111111111111111111111", "type": "commit" } },
            ])),
        )
        .with(
            "api.github.com/repos/moyn-dev/kept/git/matching-refs/tags",
            client::response().json(json!([
                { "ref": "refs/tags/v1", "object": { "sha": "2222222222222222222222222222222222222222", "type": "tag" } },
            ])),
        )
        .prevent_stray_requests();
    installed(granted()).await?;
    let source = GrantSource::new(&bob().await?).await?;
    let name = kept();
    let write = source
        .mint(
            BoxRepository {
                id: KEPT_ID,
                name: &name,
            },
            &GrantPermissions::parse(["contents:write"]).unwrap(),
        )
        .await?
        .expect("minted");

    assert_eq!(
        source.refs(&write.token, &name).await?,
        vec![
            GitRef {
                name: "refs/heads/main".to_owned(),
                object: "1111111111111111111111111111111111111111".to_owned(),
            },
            GitRef {
                name: "refs/tags/v1".to_owned(),
                object: "2222222222222222222222222222222222222222".to_owned(),
            },
        ]
    );

    Ok(())
}

#[laravel::test(app = simulated_kitchen)]
async fn simulated_github_answers_private_and_empty_from_the_sign_in(app: Application) -> laravel::Result<()> {
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("admin", "moyn-dev/kept,moyn-dev/kitchen"),
            ("private", "moyn-dev/kept"),
            ("empty", "moyn-dev/kept"),
        ])
        .await
        .assert_redirect();
    let bob = User::first_where(User::login.eq("bob")).await?.expect("signed in");
    let source = GrantSource::new(&bob).await?;
    let id = app::testing::repository("moyn-dev/kept").id();
    let name = kept();
    let read = source
        .mint(
            BoxRepository { id, name: &name },
            &GrantPermissions::parse(["contents:read"]).unwrap(),
        )
        .await?
        .expect("minted");

    let found = source.repository_by_id(&read.token, id).await?.expect("found");
    assert!(found.is_private());
    assert!(source.refs(&read.token, &name).await?.is_empty());
    let kitchen: Repository = "moyn-dev/kitchen".parse()?;
    assert!(
        !source
            .repository_by_id(&read.token, app::testing::repository("moyn-dev/kitchen").id())
            .await?
            .expect("found")
            .is_private()
    );
    assert_eq!(source.refs(&read.token, &kitchen).await?.len(), 1);
    assert!(source.repository_by_id(&read.token, 1).await?.is_none());

    // What a simulated Keep would have pushed is there from then on.
    let pushed = vec![GitRef {
        name: "refs/heads/main".to_owned(),
        object: "3333333333333333333333333333333333333333".to_owned(),
    }];
    github::note_simulated_refs(&name, &pushed).await?;
    assert_eq!(source.refs(&read.token, &name).await?, pushed);

    Ok(())
}
