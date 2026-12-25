//! A Workstation's secrets reach no log line, stored row, prop or error (ADR-0009): its key, its
//! polling secret and the pairing code (T3's `credential`). The code reaches only the body of the
//! pairing answer. Alone in its binary, because `support::logs` needs that.

mod support;

use std::sync::atomic::{AtomicU32, Ordering};

use app::actions::workstation_links;
use laravel::db;
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;
use support::workstations::*;

/// An application whose database commits to a file of its own, so the bytes on disk can be read.
fn committing_app() -> Application {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let file = std::env::temp_dir().join(format!(
        "kitchen-workstation-secrets-{}-{}.sqlite",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    ));

    app::testing::committing(&format!("sqlite://{}?mode=rwc", file.display()))
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

struct OwnDatabase(String);

impl OwnDatabase {
    async fn of_this_test() -> laravel::Result<Self> {
        Ok(Self(
            db::query!("select file from pragma_database_list where name = 'main'")
                .scalar::<String>()
                .await?
                .expect("the test database is a file"),
        ))
    }

    /// Every byte the database keeps on disk: the file and its journals.
    fn bytes(&self) -> Vec<u8> {
        ["", "-wal", "-journal"]
            .iter()
            .filter_map(|suffix| std::fs::read(format!("{}{suffix}", self.0)).ok())
            .flatten()
            .collect()
    }
}

impl Drop for OwnDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
        }
    }
}

fn holds(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle.as_bytes())
}

#[laravel::test(app = committing_app)]
async fn no_key_polling_secret_or_pairing_code_is_logged_stored_or_shown(app: Application) -> laravel::Result<()> {
    let (lines, _guard) = support::logs::capture();
    let database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let mut shown = Vec::new();

    let browser = sign_in(&app, &Person::new("bob")).await;
    let started = start_sign_up(&app).await;
    let secret = started["secret"].as_str().unwrap().to_owned();
    let code = started["user_code"].as_str().unwrap().to_owned();
    let page = app
        .post("/settings/workstations/approve")
        .with_cookies_from(&browser)
        .form([("code", code.as_str())])
        .await;
    shown.push(page.assert_ok().text());
    let approved = approve(&app, &browser, &code, "auto").await;
    shown.push(approved.assert_ok().text());
    let collected = poll(&app, &secret).await.assert_ok().json();
    let key = collected["key"].as_str().expect("a key").to_owned();
    shown.push(poll(&app, &secret).await.text());

    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let workstation = app::models::Workstation::query()
        .first()
        .await?
        .expect("the Workstation");
    let record = choose(&record, &workstation).await;
    project.run("bob-kitchen-7");
    let paired = pairing(&app, &key, &record, false).await;
    assert!(
        paired.assert_ok().text().contains(CODE),
        "the code is in the pairing answer"
    );
    shown.push(pairing(&app, &key, &record, false).await.text());
    shown.push(
        ws_post(
            &app,
            &key,
            "/api/workstation/reports",
            json!({ "box": format!("B-{}", record.id), "result": "linked", "message": "linked" }),
        )
        .await
        .text(),
    );
    shown.push(ws_get(&app, &key, "/api/workstation/boxes").await.text());
    project.redeem("bob-kitchen-7", "link-session");
    app.travel(3.minutes());
    project.advance(180);
    workstation_links::reconcile(&record).await?;
    // A code that comes back wider is revoked, and its error does not carry it either.
    app.travel(3.minutes());
    project.advance(180);
    project.with_t3("bob-kitchen-7", |t3| t3.wider = true);
    shown.push(pairing(&app, &key, &record, true).await.text());
    app::actions::workstations::remove(&workstation).await?;
    shown.push(ws_get(&app, &key, "/api/workstation/boxes").await.text());

    let logged = lines.all();
    assert!(
        !lines.holding("Workstation").is_empty(),
        "the log was captured: {logged}"
    );
    let stored = database.bytes();
    assert!(!stored.is_empty(), "the database was read");
    for (name, value) in [
        ("key", key.as_str()),
        ("polling secret", &secret),
        ("pairing code", CODE),
    ] {
        assert!(!logged.contains(value), "a log line holds the {name}");
        assert!(!holds(&stored, value), "the database holds the {name}");
        for body in &shown {
            assert!(!body.contains(value), "an answer holds the {name}: {body}");
        }
    }

    Ok(())
}
