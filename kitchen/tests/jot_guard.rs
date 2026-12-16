mod support;

use app::actions::{github, jot};
use app::http::guards::JotTokens;
use app::models::User;
use laravel::auth::RequestGuard;
use laravel::http::{Request, client};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;
use support::cli::simulated_app;

const BOX_TOKEN: &str = "box-automation-token";
const MCP_TOKEN: &str = "mcp-automation-token";

async fn caller(token: &str) -> laravel::Result<Option<User>> {
    let request = axum::http::Request::builder()
        .header("authorization", format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    JotTokens.user(&Request::from_http(request)).await
}

#[laravel::test(app = simulated_app)]
async fn only_a_yes_from_jot_is_cached_for_one_minute(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    {
        let _http = support::jot::identities(["alice-id"]);
        jot::set(&alice, BOX_TOKEN).await?.unwrap();
    }
    let http = client::fake()
        .with(
            "https://jot.moyn.dev/_api/auth/automation-token",
            client::sequence()
                .push(client::failed_connection())
                .push(401)
                .push(json!({"access_token": "access"}))
                .push(401),
        )
        .with("https://jot.moyn.dev/_api/whoami", json!({"id": "alice-id"}));
    assert_eq!(caller(MCP_TOKEN).await.unwrap_err().status(), 503);
    assert_eq!(caller(MCP_TOKEN).await.unwrap_err().status(), 401);
    assert_eq!(caller(MCP_TOKEN).await?.unwrap().id, alice.id);
    app.travel(59.seconds());
    assert_eq!(caller(MCP_TOKEN).await?.unwrap().id, alice.id);
    http.assert_sent_count(4);
    app.travel(2.seconds());
    assert_eq!(caller(MCP_TOKEN).await.unwrap_err().status(), 401);
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_unknown_identity_and_a_former_member_are_refused(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let _http = support::jot::identities(["alice-id", "unknown", "alice-id"]);
    jot::set(&alice, BOX_TOKEN).await?.unwrap();
    assert_eq!(caller("unknown-token").await.unwrap_err().status(), 403);
    github::set_simulated_member(&alice.login, false).await?;
    assert_eq!(caller(MCP_TOKEN).await.unwrap_err().status(), 403);
    app.assert_database_count("jot_identities", 1).await;
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn box_tokens_stay_refused_after_rotation_and_removal(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let http = support::jot::identities(["alice-id", "alice-id", "alice-id"]);
    jot::set(&alice, BOX_TOKEN).await?.unwrap();
    assert_eq!(caller(MCP_TOKEN).await?.unwrap().id, alice.id);
    jot::set(&alice, MCP_TOKEN).await?.unwrap();
    jot::remove(&alice).await?;
    for token in [BOX_TOKEN, MCP_TOKEN] {
        let error = caller(token).await.unwrap_err();
        assert_eq!(error.status(), 403);
        assert!(error.to_string().contains("from a Box"));
        assert!(!error.to_string().contains(token));
    }
    http.assert_sent_count(6);
    app.assert_database_count("jot_tokens", 0).await;
    Ok(())
}
