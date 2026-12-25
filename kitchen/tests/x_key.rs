//! X's app-only key on `/admin/x-key` (#613, `docs/adr/0010-x-key-page.md`). X is
//! `client::fake()` everywhere but in the redirect test, whose X is a real listener on loopback.
//! Every key here is invented.

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use app::actions::links::{self, XKey, XKeyUnreadable, key};
use app::actions::redact::Redactor;
use app::models::XApiKey;
use laravel::crypt::{Cipher, Encrypter};
use laravel::db::values;
use laravel::http::client::{self, Request};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;
use support::cli::*;

/// X's keys start with a run of `A` and hold escapes such as `%2B` and `%3D`.
const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAInventedPageKey0%2Bnot%2Freal%3DforTests01";
const OTHER_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAInventedOtherKey%3DalsoFake0123456789";
const DEPLOY_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAInventedDeployKey%2BnotReal0123456789";
const USAGE: &str = "api.x.com/2/usage/tweets";
const POST: &str = "https://x.com/ada_builds/status/1870000000000000020";

fn admin_app() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada,bea").create()
}

fn deployed_app() -> Application {
    kitchen()
        .with_envs([("KITCHEN_ADMINS", "ada"), ("KITCHEN_X_BEARER_TOKEN", DEPLOY_KEY)])
        .create()
}

fn ada() -> Person {
    Person::new("ada")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
}

async fn put_key(app: &Application, admin: &TestResponse, key: &str) -> TestResponse {
    app.put("/admin/x-key")
        .form([("bearer_token", key)])
        .with_cookies_from(admin)
        .await
}

/// X answers its usage endpoint with `status`, and the request carries `key`.
/// What a request with an `/api/cli` token and no session gets from a web page.
const CLI_REFUSED: u16 = 401;

fn x_answers(status: u16) -> client::HttpFake {
    client::fake().with(USAGE, status).prevent_stray_requests()
}

fn sent_with(http: &client::HttpFake, key: &str) {
    let bearer = format!("Bearer {key}");
    http.assert_sent(|request: &Request| {
        request.url().contains("/2/usage/tweets") && request.has_header("authorization", &bearer)
    });
}

/// What an `APP_KEY` change without `APP_PREVIOUS_KEYS` leaves: the key encrypted with another one.
async fn written_under_another_key() -> laravel::Result<()> {
    let other = Encrypter::new(Encrypter::generate_key(Cipher::Aes256Cbc), Cipher::Aes256Cbc)?;
    let ciphertext = other.encrypt_string(KEY)?;
    laravel::db::table("x_api_keys")
        .update(values! { bearer_token: ciphertext.as_str() })
        .await?;

    Ok(())
}

async fn the_key() -> laravel::Result<Option<String>> {
    Ok(links::x_key().await?.map(|key| key.expose().to_owned()))
}

#[laravel::test(app = admin_app)]
async fn only_a_kitchen_admin_reaches_the_page(app: Application) -> laravel::Result<()> {
    // X would take the key, so only the refusals keep it out.
    let http = x_answers(200);
    let bob = sign_in(&app, &Person::new("bob")).await;

    app.get("/admin/x-key").with_cookies_from(&bob).await.assert_forbidden();
    put_key(&app, &bob, KEY).await.assert_forbidden();
    app.delete("/admin/x-key")
        .with_cookies_from(&bob)
        .await
        .assert_forbidden();
    app.get("/admin/x-key").await.assert_redirect_to("/");
    app.put("/admin/x-key")
        .form([("bearer_token", KEY)])
        .await
        .assert_redirect_to("/");

    // A Box that holds an admin's `/api/cli` token has no session, so the page is not its.
    let token = cli_token(&app, &ada()).await;
    let answer = put(&app, &token, "/admin/x-key", serde_json::json!({ "bearer_token": KEY })).await;
    assert_eq!(answer.status().as_u16(), CLI_REFUSED);

    http.assert_nothing_sent();
    app.assert_database_count("x_api_keys", 0).await;

    let settings = |person: TestResponse| {
        let app = &app;
        async move { app.get("/settings").with_cookies_from(&person).await }
    };
    settings(bob)
        .await
        .assert_inertia()
        .equals("links.x_key", Value::Null)
        .etc();
    settings(sign_in(&app, &ada()).await)
        .await
        .assert_inertia()
        .equals("links.x_key", "/admin/x-key")
        .etc();

    Ok(())
}

/// ADR-0010 decision 4: each of X's answers, what the page says, and whether the key is stored.
#[laravel::test(app = admin_app)]
async fn each_answer_of_x_is_said_and_only_200_and_402_store_the_key(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada()).await;
    let cases: [(Option<u16>, bool, &str); 7] = [
        (Some(200), true, "The key is saved."),
        (
            Some(402),
            true,
            "Saved, but X says the app has no credit left, so previews fail until it has.",
        ),
        (Some(401), false, "X refused the key."),
        (
            Some(403),
            false,
            "X refused the key, or this X app may not use X's API v2.",
        ),
        (Some(429), false, "X asks to wait; try again in a few minutes."),
        (Some(500), false, "X did not answer; try again."),
        (None, false, "X did not answer; try again."),
    ];

    for (status, stored, sentence) in cases {
        XApiKey::query().delete().await?;
        let http = match status {
            Some(status) => x_answers(status),
            None => client::fake().with(USAGE, client::failed_connection()),
        };

        let answer = put_key(&app, &ada, KEY).await;

        sent_with(&http, KEY);
        answer.assert_session_missing_input("bearer_token");
        if stored {
            answer
                .assert_redirect_to("/admin/x-key")
                .assert_session_has("status", sentence);
            let row = XApiKey::query().first().await?.expect("stored");
            assert_eq!(row.set_by_login, "ada");
            assert_eq!(the_key().await?.as_deref(), Some(KEY), "{status:?}");
        } else {
            answer
                .assert_invalid(&["bearer_token"])
                .assert_invalid_messages(&[("bearer_token", sentence)]);
            app.assert_database_count("x_api_keys", 0).await;
        }
    }

    Ok(())
}

#[laravel::test(app = admin_app)]
async fn a_key_with_a_space_or_a_control_character_inside_is_refused_without_asking_x(
    app: Application,
) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let ada = sign_in(&app, &ada()).await;

    for pasted in [
        "",
        "   ",
        "AAAAAAAAAA BBBBBBBBBB",
        "AAAAAAAAAA\nBBBBBBBBBB",
        "AAAAAAAAAA\u{7f}BBBBB",
    ] {
        put_key(&app, &ada, pasted)
            .await
            .assert_invalid(&["bearer_token"])
            .assert_session_missing_input("bearer_token");
    }
    http.assert_nothing_sent();
    app.assert_database_count("x_api_keys", 0).await;

    // Spaces around it are trimmed, and its escapes are kept as they are.
    let http = x_answers(200);
    put_key(&app, &ada, &format!("  {KEY}\n"))
        .await
        .assert_redirect_to("/admin/x-key");
    sent_with(&http, KEY);
    assert_eq!(the_key().await?.as_deref(), Some(KEY));

    Ok(())
}

/// The page shows who saved the key and when, never the key.
#[laravel::test(app = admin_app)]
async fn the_page_shows_the_key_saved_and_never_the_key(app: Application) -> laravel::Result<()> {
    let _http = x_answers(200);
    let ada = sign_in(&app, &ada()).await;
    app.get("/admin/x-key")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Admin/XKey")
        .equals("source", "none")
        .equals("saved", Value::Null)
        .equals("unreadable", false)
        .equals("deploy_setting", false);

    put_key(&app, &ada, KEY).await.assert_redirect_to("/admin/x-key");
    let page = app.get("/admin/x-key").with_cookies_from(&ada).await;

    page.assert_ok().assert_dont_see(KEY).assert_dont_see("InventedPageKey");
    page.assert_inertia()
        .component("Admin/XKey")
        .equals("source", "page")
        .equals("saved.set_by_login", "ada")
        .equals("unreadable", false)
        .etc();
    let stored = XApiKey::query().first().await?.unwrap();
    assert!(!format!("{stored:?}").contains("InventedPageKey"));
    assert!(!serde_json::to_string(&stored)?.contains("InventedPageKey"));
    assert_eq!(format!("{:?}", XKey::parse(KEY).unwrap()), "XKey(..)");

    Ok(())
}

/// ADR-0010 decision 5: the saved key wins over the deploy setting, and the deploy setting is the
/// fallback after a delete.
#[laravel::test(app = deployed_app)]
async fn the_saved_key_wins_and_the_deploy_setting_is_the_fallback_after_delete(
    app: Application,
) -> laravel::Result<()> {
    let _http = x_answers(200);
    let ada = sign_in(&app, &ada()).await;
    let page = |app: &Application, ada: &TestResponse| app.get("/admin/x-key").with_cookies_from(ada);

    page(&app, &ada)
        .await
        .assert_inertia()
        .equals("source", "deploy_setting")
        .equals("deploy_setting", true)
        .etc();
    assert_eq!(the_key().await?.as_deref(), Some(DEPLOY_KEY));

    put_key(&app, &ada, KEY).await.assert_redirect_to("/admin/x-key");
    page(&app, &ada)
        .await
        .assert_dont_see(DEPLOY_KEY)
        .assert_inertia()
        .equals("source", "page")
        .equals("deploy_setting", true)
        .etc();
    assert_eq!(the_key().await?.as_deref(), Some(KEY));
    // Redaction knows both: the deploy setting stays in the env file.
    let known = Redactor::of_repository(&"moyn-dev/kitchen".parse()?).await?;
    assert_eq!(known.text(&format!("{KEY} {DEPLOY_KEY}")), "[secret] [secret]");
    // And each as an agent that URL-decodes it prints it, glued where the X key shape misses it.
    let decoded = KEY.replace("%2B", "+").replace("%2F", "/").replace("%3D", "=");
    assert_eq!(known.text(&format!("zz{decoded}")), "zz[secret]");

    app.delete("/admin/x-key")
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to("/admin/x-key")
        .assert_session_has(
            "status",
            "The saved X key is deleted. The key from the deploy setting KITCHEN_X_BEARER_TOKEN applies now.",
        );
    assert_eq!(the_key().await?.as_deref(), Some(DEPLOY_KEY));
    page(&app, &ada)
        .await
        .assert_inertia()
        .equals("source", "deploy_setting")
        .equals("saved", Value::Null)
        .etc();

    Ok(())
}

/// ADR-0010 decision 7: after an `APP_KEY` change without `APP_PREVIOUS_KEYS` the page still
/// works, a delete works, and X previews are refused with the sentence that names
/// `APP_PREVIOUS_KEYS`; the deploy setting is not used in the saved key's place.
#[laravel::test(app = deployed_app)]
async fn an_unreadable_key_stops_x_previews_and_nothing_else(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada()).await;
    {
        let _http = x_answers(200);
        put_key(&app, &ada, KEY).await.assert_redirect_to("/admin/x-key");
    }
    written_under_another_key().await?;

    app.get("/admin/x-key")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("source", "page")
        .equals("saved.set_by_login", "ada")
        .equals("unreadable", true)
        .etc();
    let unreadable = links::x_key().await.expect_err("an unreadable key is an error");
    assert!(unreadable.is::<XKeyUnreadable>());
    assert!(XKeyUnreadable.to_string().contains("APP_PREVIOUS_KEYS"));

    let http = client::fake().prevent_stray_requests();
    app.get("/links")
        .with_cookies_from(&ada)
        .await
        .assert_inertia()
        .equals("x_ready", true)
        .etc();
    app.post("/links")
        .form([("url", POST)])
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to("/links")
        .assert_session_has("status", XKeyUnreadable.to_string());
    http.assert_nothing_sent();
    app.assert_database_count("link_drafts", 0).await;

    // Redaction goes on without it, and knows the key by its shape.
    let known = Redactor::of_repository(&"moyn-dev/kitchen".parse()?).await?;
    assert_eq!(known.text(&format!("echo {KEY}")), "echo [secret]");

    app.delete("/admin/x-key")
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to("/admin/x-key");
    app.assert_database_count("x_api_keys", 0).await;
    assert_eq!(the_key().await?.as_deref(), Some(DEPLOY_KEY));

    Ok(())
}

/// ADR-0010 decision 1: a save is an upsert on `singleton`; two saves leave one row, the last.
#[laravel::test(app = admin_app)]
async fn two_saves_leave_one_row_and_the_last_wins(app: Application) -> laravel::Result<()> {
    let _http = x_answers(200);
    let ada = sign_in(&app, &ada()).await;
    let bea = sign_in(&app, &Person::new("bea")).await;

    put_key(&app, &ada, KEY).await.assert_redirect_to("/admin/x-key");
    put_key(&app, &bea, OTHER_KEY).await.assert_redirect_to("/admin/x-key");

    app.assert_database_count("x_api_keys", 1).await;
    let row = XApiKey::query().first().await?.unwrap();
    assert_eq!(row.set_by_login, "bea");
    assert_eq!(the_key().await?.as_deref(), Some(OTHER_KEY));

    let (ada, bea) = (user("ada").await?, user("bea").await?);
    let (first, second) = (XKey::parse(KEY).unwrap(), XKey::parse(OTHER_KEY).unwrap());
    let (a, b) = tokio::join!(key::save(&ada, &first), key::save(&bea, &second));
    assert!(a?.stores() && b?.stores());
    app.assert_database_count("x_api_keys", 1).await;

    Ok(())
}

#[laravel::test(app = admin_app)]
async fn the_writes_are_throttled_and_their_body_is_small(app: Application) -> laravel::Result<()> {
    let _http = client::fake().prevent_stray_requests();
    let ada = sign_in(&app, &ada()).await;

    put_key(&app, &ada, &"A".repeat(5000)).await.assert_status(413);
    for _ in 0..10 {
        app.delete("/admin/x-key")
            .with_cookies_from(&ada)
            .await
            .assert_redirect_to("/admin/x-key");
    }
    app.delete("/admin/x-key")
        .with_cookies_from(&ada)
        .await
        .assert_status(429);

    Ok(())
}

/// ADR-0010 decision 6: the Kitchen hands the key to X alone: it is in no `sc` command line, no
/// `box.sh secrets` input and no file sent to a Box.
#[laravel::test(app = admin_app)]
async fn the_saved_key_reaches_no_box(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &ada()).await;
    {
        let _http = x_answers(200);
        put_key(&app, &browser, KEY).await.assert_redirect_to("/admin/x-key");
    }
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(&app, &ada()).await;

    launch(&app, &token, "kitchen#7").await.assert_status(202);

    let ran = processes.ran();
    assert!(
        ran.iter().any(|process| process.command().contains("box.sh secrets")),
        "the Launch reached the Box"
    );
    for process in &ran {
        let input = String::from_utf8_lossy(process.input().unwrap_or_default());
        for part in [KEY, "InventedPageKey"] {
            assert!(!process.command().contains(part), "{}", process.command());
            assert!(!input.contains(part), "the input of {}", process.command());
        }
    }

    Ok(())
}

/// The X stand-in for the redirect test: one listener answers every request with a `302` to the
/// other, on another host (`127.0.0.2`); the other counts what reaches it.
struct Redirecting {
    x: u16,
    elsewhere_hits: Arc<AtomicUsize>,
}

fn redirecting() -> &'static Redirecting {
    static STAND_IN: OnceLock<Redirecting> = OnceLock::new();
    STAND_IN.get_or_init(|| {
        let elsewhere = TcpListener::bind("127.0.0.2:0").unwrap();
        let elsewhere_port = elsewhere.local_addr().unwrap().port();
        let elsewhere_hits = Arc::new(AtomicUsize::new(0));
        let hits = elsewhere_hits.clone();
        std::thread::spawn(move || {
            for stream in elsewhere.incoming().flatten() {
                hits.fetch_add(1, Ordering::SeqCst);
                answer(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                );
            }
        });
        let x = TcpListener::bind("127.0.0.1:0").unwrap();
        let x_port = x.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let redirect = format!(
                "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.2:{elsewhere_port}/stolen\r\ncontent-length: 0\r\n\
                 connection: close\r\n\r\n"
            );
            for stream in x.incoming().flatten() {
                answer(stream, &redirect);
            }
        });

        Redirecting {
            x: x_port,
            elsewhere_hits,
        }
    })
}

fn answer(mut stream: std::net::TcpStream, response: &str) {
    let mut request = [0_u8; 8192];
    let _ = stream.read(&mut request);
    let _ = stream.write_all(response.as_bytes());
}

fn redirecting_app() -> Application {
    kitchen()
        .with_envs([
            ("KITCHEN_ADMINS", "ada"),
            (
                "KITCHEN_X_API_URL",
                format!("http://127.0.0.1:{}", redirecting().x).as_str(),
            ),
        ])
        .create()
}

/// ADR-0010 decision 4: the key reaches `KITCHEN_X_API_URL` alone. X's `302` to another host is
/// not followed, neither by the check at a save nor by a preview's post reads.
#[laravel::test(app = redirecting_app)]
async fn a_redirect_from_x_to_another_host_is_not_followed(app: Application) -> laravel::Result<()> {
    let stand_in = redirecting();
    let ada = sign_in(&app, &ada()).await;

    put_key(&app, &ada, KEY)
        .await
        .assert_invalid_messages(&[("bearer_token", "X did not answer; try again.")]);
    app.assert_database_count("x_api_keys", 0).await;

    // A key saved before X began to redirect: the preview's read is refused, not followed.
    laravel::db::table("x_api_keys").delete().await?;
    let _x = client::fake().with("/2/usage/tweets", 200);
    put_key(&app, &ada, KEY).await.assert_redirect_to("/admin/x-key");
    drop(_x);
    app.post("/links")
        .form([("url", POST)])
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to("/links")
        .assert_session_has("status", "X did not answer (HTTP 302). Try again in a minute.");

    assert_eq!(
        stand_in.elsewhere_hits.load(Ordering::SeqCst),
        0,
        "a redirect was followed"
    );

    Ok(())
}

/// ADR-0010 decision 1: the row holds the key encrypted, never as text.
#[laravel::test(app = admin_app)]
async fn the_saved_key_is_stored_encrypted(app: Application) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada()).await;
    let _http = x_answers(200);
    put_key(&app, &ada, KEY).await.assert_redirect_to("/admin/x-key");

    let stored: String = laravel::db::query!("SELECT bearer_token FROM x_api_keys")
        .scalar()
        .await?
        .expect("a saved key");
    assert!(!stored.contains(KEY) && !stored.contains("InventedPageKey"), "{stored}");
    assert_eq!(
        links::x_key().await?.map(|key| key.expose().to_owned()),
        Some(KEY.to_owned())
    );

    Ok(())
}
