use app::actions::jot;
use app::models::{JotToken, User};
use laravel::testing::prelude::*;
use serde_json::json;

const TOKEN: &str = "alice-example-automation-token";

#[laravel::test]
async fn only_the_owner_can_set_replace_or_remove_their_jot_token(app: Application) -> laravel::Result<()> {
    let alice = User::factory().create().await?;
    let bob = User::factory().create().await?;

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
