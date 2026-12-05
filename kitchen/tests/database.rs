use std::sync::atomic::{AtomicU32, Ordering};

use laravel::db;
use laravel::testing::prelude::*;

fn file() -> String {
    static NUMBER: AtomicU32 = AtomicU32::new(0);

    std::env::temp_dir()
        .join(format!(
            "kitchen-database-test-{}-{}.sqlite",
            std::process::id(),
            NUMBER.fetch_add(1, Ordering::Relaxed)
        ))
        .display()
        .to_string()
}

fn deployed_app() -> Application {
    app::testing::committing(&format!("sqlite://{}?mode=rwc", file())).create()
}

fn operators_app() -> Application {
    app::testing::committing(&format!(
        "sqlite://{}?mode=rwc&journal_mode=delete&busy_timeout=250",
        file()
    ))
    .create()
}

/// SQLite's journal mode, its `synchronous` level and its busy timeout in milliseconds, on a
/// connection the application opened.
async fn opened() -> laravel::Result<(String, i64, i64)> {
    Ok((
        db::query!("pragma journal_mode").scalar().await?.expect("a mode"),
        db::query!("pragma synchronous").scalar().await?.expect("a level"),
        db::query!("pragma busy_timeout").scalar().await?.expect("a timeout"),
    ))
}

const NORMAL: i64 = 1;
const FULL: i64 = 2;

/// The test's database file, removed when the test ends, however it ends.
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
}

impl Drop for OwnDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
        }
    }
}

/// The server, the queue worker and the scheduler are three processes on one file. As the deploy
/// writes `DATABASE_URL`, it names none of SQLite's options.
#[laravel::test(app = deployed_app)]
async fn the_database_is_opened_for_readers_beside_a_writer(_app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::of_this_test().await?;
    assert_eq!(opened().await?, ("wal".to_owned(), NORMAL, 10_000));

    Ok(())
}

#[laravel::test(app = operators_app)]
async fn an_option_the_url_names_is_kept(_app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::of_this_test().await?;
    assert_eq!(opened().await?, ("delete".to_owned(), FULL, 250));

    Ok(())
}
