//! The T3 hub (#445): a person's chosen Box, which the Kitchen links their other Boxes into.

use app::models::{BoxRecord, HubAccess, T3Hub, User};
use laravel::model::create;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

/// Bob reads `moyn-dev/kitchen`, Carol can write to it.
async fn sign_in(app: &Application, login: &str) -> TestResponse {
    let access = match login {
        "carol" => ("write", "moyn-dev/kitchen"),
        _ => ("read", "moyn-dev/kitchen"),
    };
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            access,
            ("issues", "moyn-dev/kitchen#1,moyn-dev/kitchen#2,moyn-dev/kitchen#3"),
        ])
        .await
}

async fn launched(login: &str, number: u64) -> laravel::Result<BoxRecord> {
    let user = User::first_where(User::login.eq(login)).await?.expect("signed in");
    create!(BoxRecord {
        machine: format!("{login}-kitchen-{number}"),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        title: format!("Issue {number}"),
        launched_at: laravel::now(),
    })
    .await
}

#[laravel::test(app = simulated_app)]
async fn a_hub_goes_with_its_boxs_record(app: Application) -> laravel::Result<()> {
    sign_in(&app, "bob").await;
    let hub = launched("bob", 1).await?;
    let hub_row = create!(T3Hub {
        user_id: hub.user_id,
        box_id: hub.id,
    })
    .await?;
    assert!(hub_row.auto_link);
    assert_eq!(hub_row.access, HubAccess::AutoAcceptEdits);

    BoxRecord::query().filter(BoxRecord::id.eq(hub.id)).delete().await?;
    app.assert_database_count("t3_hubs", 0).await;

    Ok(())
}
