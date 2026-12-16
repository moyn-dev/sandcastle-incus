mod support;

use std::sync::atomic::{AtomicU32, Ordering};

use app::actions::github::{RepositoryAccess, ResolvedRepository, SimulatedPerson};
use app::actions::repository_secrets;
use app::models::{GivenFrom, GivenSecret, RepositorySecret, Summary, SummaryState, User};
use laravel::crypt;
use laravel::db;
use laravel::http::client;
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

/// What GitHub answers about moyn-dev/kitchen when the repository of that name has this id.
fn kitchen_numbered(id: u64) -> ResolvedRepository {
    let repository: app::actions::github::Repository = "moyn-dev/kitchen".parse().expect("owner/name");
    let admin = SimulatedPerson {
        repositories: [(repository.clone(), RepositoryAccess::Admin)].into(),
        repository_ids: [(repository.clone(), id)].into(),
        ..SimulatedPerson::default()
    };

    admin.resolve(&repository).expect("an admin sees the repository").0
}

/// ADR-0002: what a Box was given before the Kitchen read 1Password came from the Kitchen, and
/// keeps the lifetime of a stored value.
#[laravel::test(app = deployed_app)]
async fn what_boxes_were_given_before_1password_is_kept_as_stored(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    db::query!("ALTER TABLE given_secrets DROP COLUMN source")
        .statement()
        .await?;
    db::query!("DELETE FROM migrations WHERE migration LIKE '%add_source_to_given_secrets_table'")
        .delete()
        .await?;
    let value = crypt::encrypt_string("given-before-1password")?;
    db::query!(
        "INSERT INTO given_secrets (machine, archive_id, value, created_at) \
         VALUES ('bob-kitchen-7', NULL, {value}, '2026-12-05T10:00:00Z')"
    )
    .statement()
    .await?;

    app.command("migrate --force").await.assert_successful();

    let rows = GivenSecret::query().get().await?;
    let read: Vec<_> = rows.iter().map(|row| (row.value.as_str(), row.source)).collect();
    assert_eq!(read, [("given-before-1password", GivenFrom::Stored)]);

    Ok(())
}

/// The database of a Kitchen from before #325, with the secrets an admin had set.
async fn secrets_from_before_the_id(app: &Application, names: &[&str]) -> laravel::Result<User> {
    app.command("migrate --force").await.assert_successful();
    db::query!("DROP INDEX repository_secrets_repository_id_name_unique")
        .statement()
        .await?;
    db::query!("DROP INDEX repository_secrets_owner_repo_index")
        .statement()
        .await?;
    db::query!("ALTER TABLE repository_secrets DROP COLUMN repository_id")
        .statement()
        .await?;
    db::query!(
        "CREATE UNIQUE INDEX repository_secrets_owner_repo_name_unique ON repository_secrets (owner, repo, name)"
    )
    .statement()
    .await?;
    db::query!("DELETE FROM migrations WHERE migration LIKE '%add_repository_id_to_repository_secrets_table'")
        .delete()
        .await?;

    let admin = User::factory().create().await?;
    for &name in names {
        let value = crypt::encrypt_string(&format!("the-value-of-{name}"))?;
        db::query!(
            "INSERT INTO repository_secrets (owner, repo, name, value, set_by, set_at) \
             VALUES ('moyn-dev', 'kitchen', {name}, {value}, {admin.id}, '2026-12-05T10:00:00Z')"
        )
        .statement()
        .await?;
    }

    Ok(admin)
}

/// #325: one install has secrets from before the id. The migration keeps each row and its value,
/// and the database then holds one secret of a name for each repository id.
#[laravel::test(app = deployed_app)]
async fn secrets_from_before_the_repository_id_survive_the_migration(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::of_this_test().await?;
    let admin = secrets_from_before_the_id(&app, &["API_KEY", "MIRROR_TOKEN"]).await?;

    app.command("migrate --force").await.assert_successful();

    let rows = RepositorySecret::query()
        .order_by(RepositorySecret::name.asc())
        .get()
        .await?;
    let read: Vec<_> = rows
        .iter()
        .map(|row| (row.name.as_str(), row.repository_id, row.value.as_str()))
        .collect();
    assert_eq!(
        read,
        [
            ("API_KEY", None, "the-value-of-API_KEY"),
            ("MIRROR_TOKEN", None, "the-value-of-MIRROR_TOKEN"),
        ]
    );

    // No request gives a row an id (#338): that takes an operator's `kitchen secrets:place-leftovers`.
    assert_eq!(repository_secrets::stored(&kitchen_numbered(41)).await?.len(), 0);

    // A new repository under the name holds a secret of the same name beside the first one's.
    let name = app::actions::launch::SecretName::parse("API_KEY")?;
    repository_secrets::set(&kitchen_numbered(42), &name, "the-new-repositorys-value", &admin).await?;
    let again = db::query!(
        "INSERT INTO repository_secrets (repository_id, owner, repo, name, value, set_by, set_at) \
         SELECT repository_id, owner, repo, name, value, set_by, set_at FROM repository_secrets WHERE repository_id = 42"
    )
    .statement()
    .await;
    assert!(
        again.as_ref().is_err_and(db::is_unique_violation),
        "the database refuses a second secret of one name for one repository: {again:?}"
    );

    Ok(())
}

/// #338: an operator places rows while the Kitchen serves, and may start the command twice. Two
/// runs at once, beside an admin who sets one of the secrets, end with every row with its
/// repository, one value of each secret, and the admin's value for the one that was set.
#[laravel::test(app = deployed_app)]
async fn two_placings_at_once_beside_an_admin_leave_one_value_of_each_secret(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::of_this_test().await?;
    let admin = secrets_from_before_the_id(&app, &["A_SECRET", "B_SECRET", "C_SECRET", "D_SECRET"]).await?;
    app.command("migrate --force").await.assert_successful();
    support::github_app::installed(support::github_app::granted()).await?;
    let _http = client::fake()
        .with(
            support::github_app::MINT_PATH,
            client::response().status(201).json(serde_json::json!({
                "token": support::github_app::BOX_TOKEN,
                "expires_at": "2099-01-01T00:00:00Z",
                "permissions": { "metadata": "read" },
                "repository_selection": "all",
            })),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen",
            serde_json::json!({ "id": 41, "full_name": "moyn-dev/kitchen", "created_at": "2020-01-01T00:00:00Z" }),
        )
        .prevent_stray_requests();
    let kitchen = kitchen_numbered(41);
    let name = app::actions::launch::SecretName::parse("A_SECRET")?;

    let stored: app::actions::github::Repository = "moyn-dev/kitchen".parse()?;
    let (first, second, set) = tokio::join!(
        repository_secrets::place_leftovers(&stored, 41),
        repository_secrets::place_leftovers(&stored, 41),
        repository_secrets::set(&kitchen, &name, "the-value-set-meanwhile", &admin),
    );
    first?;
    second?;
    set?;

    let rows = RepositorySecret::query()
        .order_by(RepositorySecret::name.asc())
        .get()
        .await?;
    let read: Vec<_> = rows
        .iter()
        .map(|row| (row.name.as_str(), row.repository_id, row.value.as_str()))
        .collect();
    assert_eq!(
        read,
        [
            ("A_SECRET", Some(41), "the-value-set-meanwhile"),
            ("B_SECRET", Some(41), "the-value-of-B_SECRET"),
            ("C_SECRET", Some(41), "the-value-of-C_SECRET"),
            ("D_SECRET", Some(41), "the-value-of-D_SECRET"),
        ]
    );

    Ok(())
}

#[laravel::test(app = deployed_app)]
async fn mcp_refuses_jot_tokens_saved_or_given_to_a_box_before_the_upgrade(app: Application) -> laravel::Result<()> {
    use app::actions::jot;
    use app::models::JotToken;

    let _database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    db::query!("DROP TABLE jot_box_tokens").statement().await?;
    db::query!("DROP TABLE jot_identities").statement().await?;
    db::query!("DELETE FROM migrations WHERE migration LIKE '%create_jot_identities_table'")
        .delete()
        .await?;

    let user = User::factory().create().await?;
    let saved = "current-jot-token";
    let old = "previous-jot-token";
    create!(JotToken {
        user_id: user.id,
        value: saved
    })
    .await?;
    for machine in ["bob-kitchen-7", "bob-kitchen-8"] {
        create!(GivenSecret {
            machine: machine,
            value: old,
            source: GivenFrom::Jot,
            created_at: laravel::now(),
        })
        .await?;
    }

    app.command("migrate --force").await.assert_successful();
    let http = client::fake();
    for token in [saved, old] {
        let refusal = jot::caller(token).await.unwrap_err();
        assert_eq!(refusal.status(), 403);
        assert!(refusal.to_string().contains("from a Box"));
    }
    http.assert_sent_count(0);
    assert_eq!(jot::for_launcher(user.id).await?.as_deref(), Some(saved));
    Ok(())
}
