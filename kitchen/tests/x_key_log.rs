//! What a save of X's key logs (#613, ADR-0010 decision 8): the admin's login and the outcome,
//! never the key. Alone in its binary, as `tests/support/logs.rs` needs.

mod support;

use laravel::http::client;
use laravel::testing::prelude::*;
use support::cli::*;

const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAInventedLoggedKey%2Bnot%3Dreal0123456789";

fn admin_app() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada").create()
}

#[laravel::test(app = admin_app)]
async fn a_save_logs_who_and_the_outcome_and_never_the_key(app: Application) -> laravel::Result<()> {
    let (lines, _guard) = support::logs::capture();
    let ada = sign_in(&app, &Person::new("ada")).await;
    let answers: [fn() -> client::HttpFake; 6] = [
        || client::fake().with("api.x.com/2/usage/tweets", 200),
        || client::fake().with("api.x.com/2/usage/tweets", 401),
        || client::fake().with("api.x.com/2/usage/tweets", 402),
        || client::fake().with("api.x.com/2/usage/tweets", 403),
        || client::fake().with("api.x.com/2/usage/tweets", 429),
        || client::fake().with("api.x.com/2/usage/tweets", client::failed_connection()),
    ];

    for answer in answers {
        let x = answer();
        app.put("/admin/x-key")
            .form([("bearer_token", KEY)])
            .with_cookies_from(&ada)
            .await
            .assert_session_missing_input("bearer_token");
        drop(x);
    }
    app.delete("/admin/x-key").with_cookies_from(&ada).await;
    // Redaction with a saved key it cannot decrypt warns, without the key.
    laravel::db::table("x_api_keys")
        .insert(laravel::db::values! {
            singleton: 1, bearer_token: "written with another key", set_by_login: "ada",
            set_at: laravel::now(), checked_at: laravel::now()
        })
        .await?;
    app::actions::redact::Redactor::of_repository(&"moyn-dev/kitchen".parse()?).await?;

    let saves = lines.holding("changed the X key");
    let outcomes: Vec<&str> = saves
        .iter()
        .map(|line| line.split("outcome=").nth(1).unwrap_or_default())
        .collect();
    assert_eq!(
        outcomes,
        [
            r#""stored""#,
            r#""refused by X""#,
            r#""stored without credit""#,
            r#""refused by X""#,
            r#""X asks to wait""#,
            r#""X did not answer""#,
            r#""deleted""#
        ],
        "{saves:?}"
    );
    assert!(saves.iter().all(|line| line.contains("admin=ada")), "{saves:?}");
    assert_eq!(lines.holding("APP_PREVIOUS_KEYS").len(), 1, "{}", lines.all());
    for part in [KEY, "InventedLoggedKey"] {
        assert!(!lines.all().contains(part), "{}", lines.all());
    }

    Ok(())
}
