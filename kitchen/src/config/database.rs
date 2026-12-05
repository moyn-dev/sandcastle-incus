use laravel::config::database::{ConnectionConfig, Database, Source};
use laravel::config::{self, Env};

#[config::section]
fn database(env: &Env) -> Database {
    let mut database = Database::from_env(env);
    if env.get::<String>("DB_CONNECTION").is_none() {
        database.default = "sqlite".to_owned();
    }

    database
        .add_connection(
            "sqlite",
            ConnectionConfig::new("sqlite://storage/app/database.sqlite?mode=rwc"),
        )
        .apply_env(env);

    let default = database.default.clone();
    if let Some(connection) = database.connections.get_mut(&default)
        && let Source::Url(url) = &mut connection.source
        && url.starts_with("sqlite:")
    {
        *url = for_several_processes(url);
    }

    database
}

/// How long a write waits for SQLite's one write lock before it fails.
const BUSY_TIMEOUT_MS: u32 = 10_000;

/// The web server, the queue worker and the scheduler are three processes on one SQLite file.
/// SQLite's own defaults (the rollback journal, `synchronous=full`, and SQLx's busy timeout of
/// five seconds) fit one process: no read runs while a write commits, and every commit waits for
/// the disk several times, for seconds on a loaded host. So a URL that does not choose gets the
/// write-ahead log, where reads go on beside the one writer, with `synchronous=normal`, and a
/// longer busy timeout. An option the URL names is kept, and a URL that names its journal mode
/// keeps its `synchronous` too.
fn for_several_processes(url: &str) -> String {
    let query = url.split_once('?').map_or("", |(_, query)| query);
    let names = |option: &str| query.split('&').any(|pair| pair.split('=').next() == Some(option));

    let mut options = Vec::new();
    if !names("journal_mode") {
        options.push("journal_mode=wal".to_owned());
        if !names("synchronous") {
            options.push("synchronous=normal".to_owned());
        }
    }
    if !names("busy_timeout") {
        options.push(format!("busy_timeout={BUSY_TIMEOUT_MS}"));
    }
    if options.is_empty() {
        return url.to_owned();
    }

    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}{}", options.join("&"))
}
