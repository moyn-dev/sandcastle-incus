//! `sc kitchen token list` and `revoke` (#314): `GET /api/cli/tokens`,
//! `DELETE /api/cli/tokens/{token}` and, for a Kitchen admin, `POST /api/cli/admin/revocations`.

mod support;

use app::models::CliToken;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

/// ada is the Kitchen admin.
fn kitchen_with_an_admin() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada").create()
}

/// The same with sessions in the database, as a deployed Kitchen keeps them.
fn kitchen_with_stored_sessions() -> Application {
    kitchen()
        .with_env("KITCHEN_ADMINS", "ada")
        .with_env("SESSION_DRIVER", "database")
        .create()
}

async fn id_of(token: &str) -> laravel::Result<u64> {
    Ok(CliToken::first_where(CliToken::token_hash.eq(sha256(token)))
        .await?
        .expect("the token")
        .id)
}

async fn listed(app: &Application, token: &str, query: &str) -> Vec<Value> {
    get(app, token, &format!("/api/cli/tokens{query}"))
        .await
        .assert_ok()
        .json()["tokens"]
        .as_array()
        .expect("a list of tokens")
        .clone()
}

async fn cut_off(app: &Application, token: &str, login: &str) -> laravel::testing::TestResponse {
    post(app, token, "/api/cli/admin/revocations", json!({ "login": login })).await
}

async fn works(app: &Application, token: &str) -> bool {
    get(app, token, "/api/cli/me").await.status().as_u16() == 200
}

#[laravel::test(app = kitchen_with_an_admin)]
async fn a_person_lists_their_own_tokens_by_id_and_no_value(app: Application) -> laravel::Result<()> {
    let bob = Person::new("bob");
    let first = cli_token(&app, &bob).await;
    let second = cli_token(&app, &bob).await;
    cli_token(&app, &Person::new("carol")).await;

    let tokens = listed(&app, &second, "").await;

    assert_eq!(tokens.len(), 2, "bob's two, and not carol's: {tokens:?}");
    assert_eq!(
        (tokens[0]["id"].as_u64(), tokens[0]["current"].as_bool()),
        (Some(id_of(&first).await?), Some(false))
    );
    assert_eq!(
        (tokens[1]["id"].as_u64(), tokens[1]["current"].as_bool()),
        (Some(id_of(&second).await?), Some(true))
    );
    let mut fields: Vec<&str> = tokens[1].as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        ["created_at", "current", "id", "last_used_at", "login", "name"],
        "no hash and no value"
    );
    assert_eq!(tokens[1]["login"], "bob");
    assert_eq!(tokens[1]["name"], "sc in a test");
    let answer = get(&app, &second, "/api/cli/tokens").await.text();
    for secret in [&first, &second, &sha256(&first), &sha256(&second)] {
        assert!(
            !answer.contains(secret.as_str()),
            "a token or its hash is in the answer"
        );
    }

    Ok(())
}

#[laravel::test(app = kitchen_with_an_admin)]
async fn revoking_ones_other_token_leaves_the_current_one_working(app: Application) -> laravel::Result<()> {
    let bob = Person::new("bob");
    let other = cli_token(&app, &bob).await;
    let current = cli_token(&app, &bob).await;
    let carol = cli_token(&app, &Person::new("carol")).await;

    delete(&app, &current, &format!("/api/cli/tokens/{}", id_of(&other).await?))
        .await
        .assert_no_content();

    assert!(!works(&app, &other).await, "the revoked token");
    assert!(!grant_kept(&other).await?, "its grant");
    assert!(works(&app, &current).await, "the token that revoked it");
    assert!(grant_kept(&current).await?);

    // The token sc is signed in with ends through sign-out, which also forgets it locally.
    let own = delete(&app, &current, &format!("/api/cli/tokens/{}", id_of(&current).await?)).await;
    own.assert_status(409);
    assert!(own.json()["error"].as_str().unwrap().contains("sc kitchen sign-out"));
    assert!(works(&app, &current).await);

    // Another person's token is as one that does not exist.
    delete(&app, &current, &format!("/api/cli/tokens/{}", id_of(&carol).await?))
        .await
        .assert_not_found();
    delete(&app, &current, "/api/cli/tokens/999999")
        .await
        .assert_not_found();
    assert!(works(&app, &carol).await);

    Ok(())
}

#[laravel::test(app = kitchen_with_an_admin)]
async fn sign_out_still_ends_the_current_token_alone(app: Application) {
    let bob = Person::new("bob");
    let other = cli_token(&app, &bob).await;
    let current = cli_token(&app, &bob).await;

    delete(&app, &current, "/api/cli/token").await.assert_no_content();

    assert!(!works(&app, &current).await);
    assert!(works(&app, &other).await);
}

#[laravel::test(app = kitchen_with_an_admin)]
async fn only_a_kitchen_admin_sees_or_revokes_another_persons_tokens(app: Application) -> laravel::Result<()> {
    let bob = cli_token(&app, &Person::new("bob")).await;
    let carol = cli_token(&app, &Person::new("carol")).await;

    for path in ["/api/cli/tokens?login=carol", "/api/cli/tokens?all=true"] {
        let refused = get(&app, &bob, path).await.assert_forbidden().json();
        assert_eq!(
            refused["error"],
            "Only a Kitchen admin may see or revoke another person's CLI tokens."
        );
    }
    cut_off(&app, &bob, "carol").await.assert_forbidden();
    // Not even one's own login goes through the admin's route.
    cut_off(&app, &bob, "bob").await.assert_forbidden();

    assert!(works(&app, &carol).await, "carol's token after bob's tries");
    assert!(grant_kept(&carol).await?);
    assert!(works(&app, &bob).await);

    Ok(())
}

#[laravel::test(app = kitchen_with_an_admin)]
async fn a_kitchen_admin_revokes_every_token_of_a_person_at_once(app: Application) -> laravel::Result<()> {
    let ada = cli_token(&app, &Person::new("ada")).await;
    let bob = Person::new("bob");
    let (first, second) = (cli_token(&app, &bob).await, cli_token(&app, &bob).await);
    let carol = cli_token(&app, &Person::new("carol")).await;

    let of_bob = listed(&app, &ada, "?login=BOB").await;
    assert_eq!(of_bob.len(), 2);
    assert!(
        of_bob
            .iter()
            .all(|token| token["login"] == "bob" && token["current"] == false)
    );
    assert_eq!(listed(&app, &ada, "?all=true").await.len(), 4);

    cut_off(&app, &ada, "Bob")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "login": "Bob", "tokens": 2, "sessions": 0 }));

    for token in [&first, &second] {
        assert!(!works(&app, token).await, "bob's token after the cut-off");
        assert!(!grant_kept(token).await?, "its grant");
    }
    assert!(works(&app, &carol).await);
    assert!(works(&app, &ada).await);
    assert!(listed(&app, &ada, "?login=bob").await.is_empty());

    // The cut-off keeps nobody out: bob is a member, so he signs in again.
    let again = cli_token(&app, &bob).await;
    assert!(works(&app, &again).await);

    cut_off(&app, &ada, "nobody-here").await.assert_not_found();
    get(&app, &ada, "/api/cli/tokens?login=nobody-here")
        .await
        .assert_not_found();
    post(&app, &ada, "/api/cli/admin/revocations", json!({}))
        .await
        .assert_status(422)
        .assert_json_path("field", "login");

    Ok(())
}

#[laravel::test(app = kitchen_with_stored_sessions)]
async fn the_cut_off_ends_the_persons_browser_sessions(app: Application) {
    let ada = cli_token(&app, &Person::new("ada")).await;
    let bob = Person::new("bob");
    let browser = sign_in(&app, &bob).await;
    let carol = sign_in(&app, &Person::new("carol")).await;
    app.get("/cli").with_cookies_from(&browser).await.assert_ok();

    let ended = cut_off(&app, &ada, "bob").await.assert_ok().json();

    assert_eq!(ended["sessions"], 1, "{ended}");
    app.get("/cli").with_cookies_from(&browser).await.assert_guest();
    app.get("/cli").with_cookies_from(&carol).await.assert_ok();
}
