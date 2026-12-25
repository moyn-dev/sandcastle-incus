//! A person's action on their warnings beside another writer (#554, ADR-0007): each action runs in
//! one transaction that writes first, so it waits for SQLite's write lock as main's one `UPDATE`
//! did, and does not fail at once when it upgrades from a read.

use std::sync::atomic::{AtomicU32, Ordering};

use app::actions::warnings::{self, Dismiss};
use app::models::{User, Warning, WarningKind};
use laravel::db;
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use laravel::db::sqlx::{self, Connection};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

/// A database of the test's own that commits, in SQLite's rollback journal, so a second
/// connection can hold the write lock beside the action.
fn committing_app() -> Application {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let file = std::env::temp_dir().join(format!(
        "kitchen-warnings-lock-{}-{}.sqlite",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    ));

    app::testing::committing(&format!("sqlite://{}?mode=rwc&journal_mode=delete", file.display())).create()
}

/// The test's database file, migrated, and removed when the test ends.
struct OwnDatabase(String);

impl OwnDatabase {
    async fn migrated(app: &Application) -> laravel::Result<Self> {
        let file = db::query!("select file from pragma_database_list where name = 'main'")
            .scalar::<String>()
            .await?
            .expect("the test database is a file");
        let database = Self(file);
        app.command("migrate --force").await.assert_successful();

        Ok(database)
    }
}

impl Drop for OwnDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
        }
    }
}

/// Another writer holds the write lock for two seconds while Ada dismisses all her warnings, long
/// enough for the dismissal to reach the database meanwhile: it waits for the lock and succeeds,
/// as main's did.
#[laravel::test(app = committing_app)]
async fn dismiss_all_waits_for_another_writer(app: Application) -> laravel::Result<()> {
    let database = OwnDatabase::migrated(&app).await?;
    let ada = create!(User::factory() { login: "ada" }).await?;
    let now = Timestamp::from(laravel::now());
    create!(Warning {
        user_id: ada.id,
        kind: WarningKind::Looping,
        subject: "loop",
        opened_at: now,
        last_seen_at: now,
    })
    .await?;

    let options = SqliteConnectOptions::new().filename(&database.0);
    let mut writer = SqliteConnection::connect_with(&options)
        .await
        .expect("a second connection");
    sqlx::raw_sql("BEGIN IMMEDIATE; UPDATE warnings SET subject = subject;")
        .execute(&mut writer)
        .await
        .expect("the write lock");
    let held = async {
        laravel::task::sleep(2.seconds()).await;
        sqlx::raw_sql("COMMIT").execute(&mut writer).await.expect("committed");
    };
    let (dismissed, ()) = tokio::join!(warnings::dismiss(&ada, Dismiss::All), held);
    dismissed?;
    writer.close().await.expect("closed");

    let rows = Warning::query().filter(Warning::user_id.eq(ada.id)).get().await?;
    assert!(
        rows.iter().all(|row| row.dismissed_at.is_some()),
        "the warning is dismissed"
    );

    Ok(())
}
