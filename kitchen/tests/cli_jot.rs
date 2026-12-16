mod support;

use app::actions::jot;
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;

const JOT: &str = "/api/cli/jot";

#[laravel::test(app = simulated_app)]
async fn sc_manages_only_the_callers_jot_token_and_never_reads_it_back(app: Application) -> laravel::Result<()> {
    let alice = cli_token(&app, &Person::new("alice")).await;
    let bob = cli_token(&app, &Person::new("bob")).await;
    let _jot = support::jot::identities(["alice", "alice"]);
    let owner = user("alice").await?;
    let other = user("bob").await?;
    drop_grant(&alice).await?;

    get(&app, &alice, JOT)
        .await
        .assert_ok()
        .assert_exact_json(json!({ "login": "alice", "configured": false }));

    for value in ["first-automation-token", "replacement-automation-token"] {
        put(&app, &alice, JOT, json!({ "value": value, "user_id": other.id }))
            .await
            .assert_ok()
            .assert_exact_json(json!({ "login": "alice", "configured": true }));
        app.assert_database_missing("jot_tokens", json!({ "value": value }))
            .await;
        assert_eq!(jot::for_launcher(owner.id).await?.as_deref(), Some(value));
        assert_eq!(jot::for_launcher(other.id).await?, None);
    }

    get(&app, &bob, JOT)
        .await
        .assert_ok()
        .assert_exact_json(json!({ "login": "bob", "configured": false }));
    delete(&app, &bob, &format!("{JOT}?user_id={}", owner.id))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "login": "bob", "configured": false }));
    get(&app, &alice, JOT)
        .await
        .assert_ok()
        .assert_exact_json(json!({ "login": "alice", "configured": true }));

    for _ in 0..2 {
        delete(&app, &alice, JOT)
            .await
            .assert_ok()
            .assert_exact_json(json!({ "login": "alice", "configured": false }));
    }
    assert_eq!(jot::for_launcher(owner.id).await?, None);
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_refused_jot_update_keeps_the_saved_value_and_echoes_neither_token(app: Application) -> laravel::Result<()> {
    let alice = cli_token(&app, &Person::new("alice")).await;
    let _jot = support::jot::identities(["alice"]);
    let original = "a".repeat(4096);
    put(&app, &alice, JOT, json!({ "value": original })).await.assert_ok();

    for body in [
        json!({}),
        json!({ "value": 123 }),
        json!({ "value": "short" }),
        json!({ "value": "unacceptable token" }),
        json!({ "value": "unacceptable\nTOKEN=value" }),
        json!({ "value": "x".repeat(4097) }),
    ] {
        let response = put(&app, &alice, JOT, body).await;
        response
            .assert_status(422)
            .assert_json_path("field", "value")
            .assert_dont_see("unacceptable")
            .assert_dont_see(&original);
        assert!(response.json()["error"].is_string());
    }
    assert_eq!(jot::for_launcher(user("alice").await?.id).await?, Some(original));
    Ok(())
}
