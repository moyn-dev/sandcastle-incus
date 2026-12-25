//! The one way the Kitchen opens a SQLite database that came from a Box: T3's `statev2.sqlite`
//! and its kept copies, and agy's conversations. The Box's root wrote the whole file, schema
//! included, and the Kitchen parses it in the process that holds `APP_KEY` (ADR-0008,
//! decision 20). A database that does not open or read is unreadable; nothing opens it again
//! with weaker settings.

use std::ffi::c_int;
use std::path::Path;

use laravel::db::sqlx::Connection;
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use libsqlite3_sys as ffi;

/// Opens a copy of a Box's database read only, with `trusted_schema` off, so its views,
/// triggers and generated columns reach no function or virtual table that could do harm, and in
/// defensive mode, so no SQL can corrupt it or write its schema.
pub async fn open(path: &Path) -> laravel::Result<SqliteConnection> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    set(&mut connection, ffi::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false).await?;
    set(&mut connection, ffi::SQLITE_DBCONFIG_DEFENSIVE, true).await?;

    Ok(connection)
}

/// Turns one of SQLite's per-connection switches on or off, and fails unless SQLite says it is so.
async fn set(connection: &mut SqliteConnection, option: c_int, on: bool) -> laravel::Result<()> {
    let mut handle = connection.lock_handle().await?;
    let mut now: c_int = -1;
    // SAFETY: the lock keeps the connection's own thread off the handle, and both options take an
    // `int` and an `int *` that SQLite writes the new state to before it returns.
    let code =
        unsafe { ffi::sqlite3_db_config(handle.as_raw_handle().as_ptr(), option, c_int::from(on), &raw mut now) };
    if code != ffi::SQLITE_OK || now != c_int::from(on) {
        return Err(laravel::Error::msg(format!(
            "SQLite did not take the setting {option} for a Box's database (code {code})"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use laravel::db::sqlx::{self, AssertSqlSafe, Row};

    use super::*;
    use crate::actions::agent_sessions::agy;

    /// A database as a Box could hand it over, made by `sql`.
    async fn hostile(name: &str, sql: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("kitchen-box-database-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let options = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
        let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();

        path
    }

    async fn pragma(connection: &mut SqliteConnection, sql: &'static str) -> i64 {
        sqlx::query(sql).fetch_one(connection).await.unwrap().get(0)
    }

    #[tokio::test]
    async fn a_view_that_needs_a_trusted_schema_is_refused() {
        // `pragma_table_info` is a virtual table SQLite does not mark as innocuous.
        let path = hostile(
            "view",
            "CREATE TABLE seed (a);
             CREATE VIEW steps AS SELECT cid AS idx, 0 AS status, x'00' AS step_payload,
                 x'' AS error_details FROM pragma_table_info('seed');",
        )
        .await;

        let error = agy::read(&path).await.unwrap_err().to_string();

        assert!(error.contains("unsafe use of virtual table"), "{error}");
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn a_box_database_is_read_only_untrusted_and_defensive() {
        let path = hostile("settings", "CREATE TABLE steps (idx);").await;
        let mut connection = open(&path).await.unwrap();

        assert_eq!(pragma(&mut connection, "PRAGMA trusted_schema").await, 0);
        // Defensive mode ignores `writable_schema`, which a plain read-only connection takes.
        sqlx::query("PRAGMA writable_schema=ON")
            .execute(&mut connection)
            .await
            .unwrap();
        assert_eq!(pragma(&mut connection, "PRAGMA writable_schema").await, 0);
        let write = sqlx::query("INSERT INTO steps VALUES (1)")
            .execute(&mut connection)
            .await;
        assert!(write.unwrap_err().to_string().contains("readonly"));
        connection.close().await.unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
