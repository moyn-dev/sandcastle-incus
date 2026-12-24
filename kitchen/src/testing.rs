use laravel::Application;
use laravel::foundation::ApplicationBuilder;

use crate::actions::github::{Repository, RepositoryAccess, ResolvedRepository, SimulatedPerson};

/// Create a fresh application for tests, reading `.env.testing` or `.env` with the overrides below.
pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    environment().refresh_database()
}

/// A test application on a database of its own that commits what it writes, for the few tests
/// that need a second connection: `refresh_database` keeps a whole test in one transaction that
/// never commits, so no other connection can write beside it. The caller migrates the database
/// (`app.command("migrate --force")`) and removes the file.
pub fn committing(database_url: &str) -> ApplicationBuilder {
    environment().with_env("DATABASE_URL", database_url)
}

fn environment() -> ApplicationBuilder {
    crate::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_envs([
        ("APP_ENV", "testing"),
        ("APP_DEBUG", "true"),
        ("BCRYPT_ROUNDS", "4"),
        ("BROADCAST_CONNECTION", "discard"),
        ("CACHE_STORE", "memory"),
        ("DB_CONNECTION", "sqlite"),
        // A test is one connection in one transaction, so it keeps the rollback journal and the
        // copies `refresh_database` hands out stay single files.
        (
            "DATABASE_URL",
            "sqlite://storage/app/testing.sqlite?mode=rwc&journal_mode=delete",
        ),
        ("FEATURE_STORE", "memory"),
        ("INERTIA_SSR", "false"),
        // A test of a Launch fakes each `sc` command it expects. Tests of Repository images turn
        // them on.
        ("KITCHEN_REPOSITORY_IMAGES", "false"),
        // A test runs the tick itself (`app.tick("t3-attention")`), never a served Kitchen.
        ("KITCHEN_T3_ATTENTION", "false"),
        // Nor does a served Kitchen ask GitHub for pull requests behind a test
        // (`app.tick("pull-refresh")`, `tests/pull_refresh.rs`).
        ("KITCHEN_PULL_REFRESH", "false"),
        ("MAIL_MAILER", "log"),
        ("OTEL_SDK_DISABLED", "true"),
        ("QUEUE_CONNECTION", "sync"),
        ("SEARCH_ENGINE", "database"),
        ("SESSION_DRIVER", "memory"),
        ("SMS_SENDER", "log"),
        ("WORKFLOW_STORE", "memory"),
    ])
}

/// What simulated GitHub answers about the repository of this name, for a test that stores a
/// secret without a sign-in. The id is the one the name gives, as at `/auth/simulate` without
/// `ids`.
pub fn repository(full_name: &str) -> ResolvedRepository {
    let repository: Repository = full_name.parse().expect("owner/name");
    let admin = SimulatedPerson {
        repositories: [(repository.clone(), RepositoryAccess::Admin)].into(),
        ..SimulatedPerson::default()
    };

    admin.resolve(&repository).expect("an admin sees the repository").0
}
