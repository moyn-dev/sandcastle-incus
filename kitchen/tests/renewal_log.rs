//! The line a renewal leaves in the Kitchen's log (#296). Alone in its test binary: tracing
//! decides once, on the thread that reaches a log statement first, whether anyone listens to it,
//! so a test beside this one could reach the statement first and silence it.

mod support;

use app::actions::github::{self, RepositoryAccess};
use app::models::{BoxRecord, User};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use sha2::{Digest, Sha256};

const SECRET: &str = "kitchen_box_TheBoxsOwnRenewalSecret0123456789";
const NEXT: &str = "kitchen_box_TheNextLaunchsSecret0123456789";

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

/// bob's Box for `moyn-dev/kitchen`: it holds `SECRET`, and a Launch sent it `NEXT`.
async fn a_box_with_a_pending_secret() -> laravel::Result<BoxRecord> {
    github::set_simulated_access("bob", &"moyn-dev/kitchen".parse()?, RepositoryAccess::Write).await?;
    let bob = create!(User::factory() {
        login: "bob",
        github_id: 1001_u64,
        membership_confirmed_at: laravel::now(),
    })
    .await?;
    let record = create!(BoxRecord {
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
    let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
    update!(boxes {
        github_renewal_next_hash: hash(NEXT),
    })
    .await?;

    Ok(record)
}

/// What an operator reads to find a copied secret: who asked, as the Kitchen saw the caller, and
/// which of the Box's secrets it was. Never the secret, its hash or the token.
#[laravel::test(app = simulated_app)]
async fn a_renewal_is_logged_with_its_caller_and_which_secret_it_was(app: Application) -> laravel::Result<()> {
    a_box_with_a_pending_secret().await?;
    let (logged, _guard) = support::logs::capture();

    // Through the tunnel connector on loopback, which names the caller.
    app.post("/api/github-token")
        .with_ip([127, 0, 0, 1])
        .header("x-forwarded-for", "203.0.113.7")
        .form([("secret", SECRET)])
        .await
        .assert_ok();
    // A caller that is not the connector is not believed about who it is.
    let answer = app
        .post("/api/github-token")
        .with_ip([198, 51, 100, 9])
        .header("x-forwarded-for", "203.0.113.7")
        .form([("secret", NEXT)])
        .await;
    answer.assert_ok();
    app.post("/api/github-token")
        .with_ip([198, 51, 100, 9])
        .form([("secret", "kitchen_box_SomeoneElsesGuess0123456789")])
        .await
        .assert_forbidden();

    let renewals = logged.holding(" outcome=");
    assert_eq!(renewals.len(), 3, "{}", logged.all());
    for expected in [
        "box=bob-kitchen repository=moyn-dev/kitchen client=203.0.113.7 secret=\"current\" outcome=\"renewed\"",
        "box=bob-kitchen repository=moyn-dev/kitchen client=198.51.100.9 secret=\"next\" outcome=\"renewed\"",
        "client=198.51.100.9 secret=\"unknown\" outcome=\"unknown secret\"",
    ] {
        assert!(
            renewals.iter().any(|line| line.ends_with(expected)),
            "{expected}\n{}",
            logged.all()
        );
    }
    let token = answer.text();
    let token = token
        .strip_prefix("access_token=")
        .and_then(|rest| rest.lines().next())
        .unwrap_or_default();
    for never in [
        SECRET,
        NEXT,
        hash(SECRET).as_str(),
        hash(NEXT).as_str(),
        token,
        "SomeoneElsesGuess",
    ] {
        assert!(!never.is_empty() && !logged.all().contains(never), "{never}");
    }

    Ok(())
}
