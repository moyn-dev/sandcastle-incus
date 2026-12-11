//! What a renewal's line in the Kitchen's log says about sibling repositories. Alone in its test
//! binary, for the reason `renewal_log.rs` gives.

mod support;

use app::actions::box_github;
use app::actions::github::{self, RepositoryAccess};
use app::actions::launch::Siblings;
use app::models::{BoxRecord, JobLine, User};
use laravel::model::create;
use laravel::testing::prelude::*;
use sha2::{Digest, Sha256};

const SECRET: &str = "kitchen_box_TheBoxsOwnRenewalSecret0123456789";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", "e2e-shared-secret"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ])
        .create()
}

/// Why a sibling is not in a Box's token is for the operator: the reason tells apart a
/// repository that exists from one that does not, which no page may do.
#[laravel::test(app = simulated_app)]
async fn a_renewal_is_logged_with_what_became_of_each_sibling(app: Application) -> laravel::Result<()> {
    for (repository, access) in [
        ("moyn-dev/kitchen", RepositoryAccess::Write),
        ("moyn-dev/studio", RepositoryAccess::Write),
        ("moyn-dev/docs", RepositoryAccess::Read),
    ] {
        github::set_simulated_access("bob", &repository.parse()?, access).await?;
    }
    github::set_simulated_trouble(&"moyn-dev/flaky".parse()?, true).await?;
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
        github_renewal_hash: Sha256::digest(SECRET)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>(),
        github_repository_id: 4711_u64,
    })
    .await?;
    box_github::note_asked(
        &record,
        &Siblings::of(&["studio", "docs", "ghost", "flaky", "kitchen"]).unwrap(),
    )
    .await?;
    let (logged, _guard) = support::logs::capture();

    app.post("/api/github-token")
        .with_ip([198, 51, 100, 9])
        .form([("secret", SECRET)])
        .await
        .assert_ok();

    let renewals = logged.holding(" outcome=");
    assert_eq!(renewals.len(), 1, "{}", logged.all());
    let expected = "box=bob-kitchen repository=moyn-dev/kitchen client=198.51.100.9 secret=\"current\" \
                    outcome=\"renewed\" siblings_reached=1 siblings_out=docs:less,ghost:hidden,kitchen:own \
                    siblings_unknown=flaky";
    assert!(renewals[0].ends_with(expected), "{}", logged.all());
    // A renewal writes to no job's log, which a page shows.
    assert_eq!(JobLine::query().count().await?, 0);

    Ok(())
}
