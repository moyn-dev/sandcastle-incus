use std::sync::atomic::{AtomicU32, Ordering};

use app::models::{Summary, SummaryState};
use laravel::db;
use laravel::model::create;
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

async fn summary(archive: u64, state: SummaryState, slug: Option<&str>) -> laravel::Result<Summary> {
    create!(Summary {
        archive_id: archive,
        machine: "bob-kitchen-7",
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        login: "bob",
        title: None::<String>,
        deleted_at: laravel::now(),
        state: state,
        slug: slug.map(str::to_owned),
        tries: 1_u32,
    })
    .await
}

/// Before summaries had a unique slug, two Boxes of one name deleted on one day were given the
/// same one, and the page written last replaced the other in the brain.
#[laravel::test(app = deployed_app)]
async fn summaries_that_shared_a_slug_keep_it_only_where_the_page_is(app: Application) -> laravel::Result<()> {
    const SHARED: &str = "boxes/moyn-dev/kitchen/bob-kitchen-7-2026-12-06";
    let _database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    db::query!("DROP INDEX summaries_slug_unique").statement().await?;
    db::query!("DELETE FROM migrations WHERE migration LIKE '%unique_summary_slugs'")
        .delete()
        .await?;
    let replaced = summary(1, SummaryState::Written, Some(SHARED)).await?;
    app.travel(2.hours());
    let kept = summary(2, SummaryState::Written, Some(SHARED)).await?;
    let alone = summary(
        3,
        SummaryState::Written,
        Some("boxes/moyn-dev/kitchen/eve-kitchen-9-2026-12-06"),
    )
    .await?;
    let pending = (
        summary(4, SummaryState::Pending, None).await?,
        summary(5, SummaryState::Pending, None).await?,
    );

    app.command("migrate --force").await.assert_successful();

    let now = async |summary: &Summary| -> laravel::Result<(SummaryState, Option<String>)> {
        let summary = Summary::find(summary.id).await?.expect("the summary");
        Ok((summary.state, summary.slug))
    };
    assert_eq!(now(&kept).await?, (SummaryState::Written, Some(SHARED.to_owned())));
    assert_eq!(now(&replaced).await?, (SummaryState::Failed, None));
    let error = Summary::find(replaced.id).await?.and_then(|summary| summary.error);
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.contains("replaced this page")),
        "{error:?}"
    );
    assert_eq!(now(&alone).await?, (SummaryState::Written, alone.slug.clone()));
    for summary in [&pending.0, &pending.1] {
        assert_eq!(now(summary).await?, (SummaryState::Pending, None));
    }

    let taken = SHARED;
    let second = db::query!("UPDATE summaries SET slug = {taken} WHERE id = {alone.id}")
        .update()
        .await;
    assert!(
        second.as_ref().is_err_and(db::is_unique_violation),
        "the database refuses a slug a second time: {second:?}"
    );

    Ok(())
}
