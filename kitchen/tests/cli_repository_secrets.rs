mod support;

use app::models::RepositorySecret;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const SECRETS: &str = "/api/cli/repositories/moyn-dev/kitchen/secrets";
const VALUE: &str = "sk-live-RepositorySecret-0123456789";

const ASKS: &str = r#"
[secrets.API_KEY]
description = "the key of the test API"
required = true
[secrets.MIRROR_TOKEN]
description = "a token for the mirror"
required = false
"#;

fn admin() -> Person {
    Person::new("alice")
        .administers("moyn-dev/kitchen")
        .with("kitchen_setup", ASKS)
}

fn secret(name: &str) -> String {
    format!("{SECRETS}/{name}")
}

#[laravel::test(app = simulated_app)]
async fn an_admin_lists_sets_and_unsets_and_never_gets_a_value_back(app: Application) -> laravel::Result<()> {
    let alice = cli_token(&app, &admin()).await;

    get(&app, &alice, SECRETS).await.assert_ok().assert_exact_json(json!({
        "repository": "moyn-dev/kitchen",
        "file": { "state": "read" },
        "asked": [
            { "name": "API_KEY", "description": "the key of the test API", "required": true, "value": null },
            { "name": "MIRROR_TOKEN", "description": "a token for the mirror", "required": false, "value": null },
        ],
        "others": [],
    }));

    let set = put(&app, &alice, &secret("API_KEY"), json!({ "value": VALUE })).await;
    set.assert_ok()
        .assert_exact_json(json!({ "name": "API_KEY", "set": true }))
        .assert_dont_see(VALUE);
    put(
        &app,
        &alice,
        &secret("LEFT_OVER"),
        json!({ "value": "a-value-no-file-asks-for" }),
    )
    .await
    .assert_ok();
    let secrets = RepositorySecret::query().get().await?;
    assert_eq!(secrets.len(), 2);
    assert!(secrets.iter().any(|secret| secret.value.as_str() == VALUE));

    let listed = get(&app, &alice, SECRETS).await;
    listed
        .assert_ok()
        .assert_dont_see(VALUE)
        .assert_json_path("asked.0.value.set_by", "alice")
        .assert_json_path("asked.1.value", Value::Null)
        .assert_json_path("others.0.name", "LEFT_OVER")
        .assert_json_path("others.0.value.set_by", "alice");
    assert!(listed.json()["asked"][0]["value"]["set_at"].is_string());

    delete(&app, &alice, &secret("API_KEY"))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "name": "API_KEY", "had_value": true }));
    delete(&app, &alice, &secret("API_KEY"))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "name": "API_KEY", "had_value": false }));
    assert_eq!(RepositorySecret::query().get().await?.len(), 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_refused_name_or_value_is_a_422_that_names_the_field(app: Application) -> laravel::Result<()> {
    let alice = cli_token(&app, &admin()).await;

    let reserved = put(&app, &alice, &secret("GH_TOKEN"), json!({ "value": VALUE })).await;
    reserved
        .assert_status(422)
        .assert_json_path("field", "name")
        .assert_dont_see(VALUE);
    put(&app, &alice, &secret("lower-case"), json!({ "value": VALUE }))
        .await
        .assert_status(422)
        .assert_json_path("field", "name");
    put(&app, &alice, &secret("API_KEY"), json!({ "value": "short" }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "error": "A value needs at least 8 characters on each line, so a Launch's log can hide it.",
            "field": "value",
        }));
    let huge = "x".repeat(64 * 1024 + 1);
    put(&app, &alice, &secret("API_KEY"), json!({ "value": huge }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "error": "A value may be at most 64 KiB.", "field": "value" }));
    put(&app, &alice, &secret("API_KEY"), json!({}))
        .await
        .assert_status(422)
        .assert_json_path("field", "value");

    app.assert_database_count("repository_secrets", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_value_keeps_its_spaces(app: Application) -> laravel::Result<()> {
    let alice = cli_token(&app, &admin()).await;
    let spaced = "  -----BEGIN KEY-----\n  0123456789abcdef  \n";

    put(&app, &alice, &secret("API_KEY"), json!({ "value": spaced }))
        .await
        .assert_ok();

    let secrets = RepositorySecret::query().get().await?;
    assert_eq!(secrets[0].value.as_str(), spaced);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn only_an_admin_of_an_org_repository_reaches_its_secrets(app: Application) -> laravel::Result<()> {
    let alice = cli_token(&app, &admin()).await;
    put(&app, &alice, &secret("API_KEY"), json!({ "value": VALUE }))
        .await
        .assert_ok();

    let rita = cli_token(&app, &Person::new("rita").writes("moyn-dev/kitchen")).await;
    get(&app, &rita, SECRETS)
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "error": "Only an admin of moyn-dev/kitchen on GitHub may set its secrets." }));
    put(&app, &rita, &secret("API_KEY"), json!({ "value": "ritas-own-value-1" }))
        .await
        .assert_status(403);
    delete(&app, &rita, &secret("API_KEY")).await.assert_status(403);

    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;
    get(&app, &sam, SECRETS)
        .await
        .assert_not_found()
        .assert_exact_json(json!({ "error": "There is no such thing, or you may not see it." }));
    put(&app, &sam, &secret("API_KEY"), json!({ "value": "sams-own-value-12" }))
        .await
        .assert_not_found();
    delete(&app, &sam, &secret("API_KEY")).await.assert_not_found();

    get(&app, &alice, "/api/cli/repositories/elsewhere/kitchen/secrets")
        .await
        .assert_not_found();

    let secrets = RepositorySecret::query().get().await?;
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].value.as_str(), VALUE);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_a_grant_every_endpoint_asks_for_github(app: Application) -> laravel::Result<()> {
    let alice = cli_token(&app, &admin()).await;
    drop_grant(&alice).await?;

    for answer in [
        get(&app, &alice, SECRETS).await,
        put(&app, &alice, &secret("API_KEY"), json!({ "value": VALUE })).await,
        delete(&app, &alice, &secret("API_KEY")).await,
    ] {
        answer
            .assert_status(428)
            .assert_exact_json(json!({ "error": "github_token_needed" }));
    }
    app.assert_database_count("repository_secrets", 0).await;

    Ok(())
}
