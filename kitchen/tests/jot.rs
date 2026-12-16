mod support;

use app::actions::jot;
use app::models::{JotToken, User};
use laravel::testing::prelude::*;
use serde_json::json;

const TOKEN: &str = "alice-example-automation-token";

#[laravel::test]
async fn only_the_owner_can_set_replace_or_remove_their_jot_token(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let bob = User::factory().create().await?;
    let _jot = support::jot::identities(["alice", "bob", "alice"]);

    app.put("/jot")
        .acting_as(&alice)
        .form([("value", TOKEN), ("user_id", &bob.id.to_string())])
        .await
        .assert_redirect_to("/jot")
        .assert_session_missing_input("value");
    assert_eq!(jot::for_launcher(alice.id).await?.as_deref(), Some(TOKEN));
    app.assert_database_missing("jot_tokens", json!({ "value": TOKEN }))
        .await;
    let stored = JotToken::first_where(JotToken::user_id.eq(alice.id)).await?.unwrap();
    assert!(!format!("{stored:?}").contains(TOKEN));
    assert!(!serde_json::to_string(&stored)?.contains(TOKEN));

    for (user, configured) in [(&alice, true), (&bob, false)] {
        let page = app.get("/jot").acting_as(user).await;
        page.assert_ok().assert_dont_see(TOKEN);
        page.assert_inertia()
            .component("Jot")
            .equals("configured", configured)
            .etc();
    }

    app.put("/jot")
        .acting_as(&bob)
        .form([("value", "bob-example-token")])
        .await
        .assert_redirect_to("/jot");
    app.put("/jot")
        .acting_as(&alice)
        .form([("value", "alice-replacement")])
        .await
        .assert_redirect_to("/jot");
    app.assert_database_count("jot_tokens", 2).await;
    assert_eq!(jot::for_launcher(alice.id).await?.as_deref(), Some("alice-replacement"));
    app.delete("/jot").acting_as(&alice).await.assert_redirect_to("/jot");
    assert_eq!(jot::for_launcher(alice.id).await?, None);
    assert_eq!(jot::for_launcher(bob.id).await?.as_deref(), Some("bob-example-token"));
    Ok(())
}

#[laravel::test]
async fn a_refused_jot_token_never_returns_as_old_input(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let _jot = support::jot::identities(["alice"]);
    jot::set(&alice, TOKEN).await?.unwrap();
    for value in [
        "",
        "short",
        &"x".repeat(4097),
        " containing-space",
        "example token",
        "control\u{7f}char",
        "token\nINJECT=value",
    ] {
        app.put("/jot")
            .acting_as(&alice)
            .form([("value", value)])
            .await
            .assert_invalid(&["value"])
            .assert_session_missing_input("value");
    }
    assert_eq!(jot::for_launcher(alice.id).await?.as_deref(), Some(TOKEN));
    Ok(())
}

#[laravel::test]
async fn guests_cannot_manage_jot_tokens(app: Application) {
    app.get("/jot").await.assert_redirect_to("/");
    app.put("/jot").form([("value", TOKEN)]).await.assert_redirect_to("/");
    app.delete("/jot").await.assert_redirect_to("/");
    app.assert_database_count("jot_tokens", 0).await;
}

#[laravel::test]
async fn saving_verifies_ownership_and_removal_preserves_the_link(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let bob = User::factory().create().await?;
    let http = support::jot::identities(["alice-id", "bob-id", "alice-id"]);
    app.put("/jot")
        .acting_as(&alice)
        .form([("value", TOKEN)])
        .await
        .assert_redirect_to("/jot");
    http.assert_sent(|request| {
        request.method() == "POST" && request.json::<serde_json::Value>().unwrap() == json!({"token": TOKEN})
    });
    http.assert_sent(|request| request.method() == "GET" && request.has_header("authorization", "Bearer jot-access"));
    app.assert_database_has(
        "jot_identities",
        json!({"user_id": alice.id, "identity_id": "alice-id"}),
    )
    .await;
    app.put("/jot")
        .acting_as(&alice)
        .form([("value", "bob-automation-token")])
        .await
        .assert_invalid(&["value"]);
    assert_eq!(jot::for_launcher(alice.id).await?.as_deref(), Some(TOKEN));
    app.delete("/jot").acting_as(&alice).await.assert_redirect_to("/jot");
    app.put("/jot")
        .acting_as(&bob)
        .form([("value", TOKEN)])
        .await
        .assert_invalid(&["value"]);
    app.assert_database_has(
        "jot_identities",
        json!({"user_id": alice.id, "identity_id": "alice-id"}),
    )
    .await;
    app.assert_database_count("jot_tokens", 0).await;
    Ok(())
}
