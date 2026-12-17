//! The line an ask for a grant leaves in the Kitchen's log (#435). Alone in its test binary, as
//! `tests/renewal_log.rs` is: tracing decides once, on the thread that reaches a log statement
//! first, whether anyone listens to it.

mod support;

use app::actions::github::{self, Repository, RepositoryAccess, SimulatedPerson};
use app::models::{BoxRecord, User};
use laravel::model::create;
use laravel::testing::prelude::*;
use support::hash;

const SECRET: &str = "kitchen_box_TheBoxsOwnRenewalSecret0123456789";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", "e2e-shared-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .create()
}

#[laravel::test(app = simulated_app)]
async fn an_ask_for_a_grant_is_logged_with_what_was_minted_and_never_the_token(
    app: Application,
) -> laravel::Result<()> {
    let kitchen: Repository = "moyn-dev/kitchen".parse()?;
    github::remember_simulated(&SimulatedPerson {
        login: "bob".to_owned(),
        member: true,
        repositories: [(kitchen.clone(), RepositoryAccess::Write)].into(),
        repository_ids: [(kitchen.clone(), 4711)].into(),
        kitchen_setup: Some(
            "[[github.grants]]\nrepository = \"kitchen\"\npermissions = [\"workflows:write\"]\n".to_owned(),
        ),
        ..SimulatedPerson::default()
    })
    .await?;
    github::set_simulated_access("bob", &kitchen, RepositoryAccess::Write).await?;
    let bob = create!(User::factory() {
        login: "bob",
        github_id: 1001_u64,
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
        github_repository_id: 4711_u64,
    })
    .await?;
    let (logged, _guard) = support::logs::capture();

    let answer = app
        .post("/api/github-token/grants")
        .with_ip([127, 0, 0, 1])
        .header("x-forwarded-for", "203.0.113.7")
        .form([
            ("secret", SECRET),
            ("repository", "kitchen"),
            ("permissions", "workflows:write"),
        ])
        .await;
    answer.assert_ok();
    app.post("/api/github-token/grants")
        .with_ip([198, 51, 100, 9])
        .form([
            ("secret", SECRET),
            ("repository", "kitchen"),
            ("permissions", "actions:read"),
        ])
        .await
        .assert_forbidden();

    let asks = logged.holding(" outcome=");
    assert_eq!(asks.len(), 2, "{}", logged.all());
    for expected in [
        "box=bob-kitchen repository=moyn-dev/kitchen asked=moyn-dev/kitchen \
         permissions=contents:write pull_requests:write issues:write workflows:write client=203.0.113.7 \
         secret=\"current\" outcome=\"granted\"",
        "box=bob-kitchen repository=moyn-dev/kitchen asked=kitchen client=198.51.100.9 secret=\"current\" \
         outcome=\"not approved\"",
    ] {
        assert!(
            asks.iter().any(|line| line.ends_with(expected)),
            "{expected}\n{}",
            logged.all()
        );
    }
    let token = answer
        .text()
        .strip_prefix("access_token=")
        .and_then(|rest| rest.lines().next())
        .unwrap_or_default()
        .to_owned();
    for never in [SECRET, hash(SECRET).as_str(), token.as_str()] {
        assert!(!never.is_empty() && !logged.all().contains(never), "{never}");
    }

    Ok(())
}
