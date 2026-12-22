//! Archives holding sessions of all three agents, for the session index and the explorer (#436).

use app::models::Archive;
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use laravel::db::sqlx::{self, AssertSqlSafe, Connection};
use laravel::model::update;
use laravel::storage::FakeDisk;
use sha2::{Digest, Sha256};

pub const CLAUDE: &str = include_str!("../fixtures/sessions/claude.jsonl");
pub const CODEX: &str = include_str!("../fixtures/sessions/codex.jsonl");
const T3_SQL: &str = include_str!("../fixtures/sessions/t3.sql");

pub const CLAUDE_PATH: &str = ".claude/projects/-home-lena-kitchen/s-1.jsonl";
pub const SUBAGENT_PATH: &str = ".claude/projects/-home-lena-kitchen/s-1/subagents/agent-a1.jsonl";
pub const CODEX_PATH: &str = ".codex/sessions/2026/12/16/rollout-2026-12-16T19-35-36-01a2805a.jsonl";
pub const T3_PATH: &str = ".t3/userdata/statev2.sqlite";

/// A Claude Code session of five turns with a rebuild, one turn over 200,000 tokens (#524).
pub const TURNS: &str = include_str!("../fixtures/sessions/claude-turns.jsonl");
pub const TURNS_PATH: &str = ".claude/projects/-home-lena-kitchen/s-turns.jsonl";

/// A Claude Code session that loops on a failing test, waits for a person, and tests in the
/// background before it ends.
pub const INSIGHTS: &str = include_str!("../fixtures/sessions/claude-insights.jsonl");
pub const INSIGHTS_PATH: &str = ".claude/projects/-home-lena-kitchen/s-insights.jsonl";

/// T3's two threads with the provider threads they ran on: `thr-a` names its active one, which is
/// not its newest; `thr-sub` names none, so its newest counts.
pub const PROVIDER_THREADS: &str = r#"
CREATE TABLE orchestration_v2_projection_provider_threads (
  provider_thread_id TEXT PRIMARY KEY,
  thread_id TEXT,
  provider TEXT NOT NULL,
  status TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  payload_json TEXT NOT NULL
);
INSERT INTO orchestration_v2_projection_provider_threads VALUES
 ('pt-a1', 'thr-a', 'codex', 'idle', '2026-12-16T19:00:01.000Z',
  '{"nativeThreadRef":{"driver":"codex","nativeId":"01a2805a-60b2-7480-a974-0625b714b290","strength":"strong"}}'),
 ('pt-a2', 'thr-a', 'claudeAgent', 'idle', '2026-12-16T19:00:09.000Z',
  '{"nativeThreadRef":{"driver":"claudeAgent","nativeId":"s-1","strength":"strong"}}'),
 ('pt-s1', 'thr-sub', 'claudeAgent', 'idle', '2026-12-16T19:00:03.000Z',
  '{"nativeThreadRef":{"driver":"claudeAgent","nativeId":"s-1","strength":"strong"}}'),
 ('pt-s2', 'thr-sub', 'claudeAgent', 'idle', '2026-12-16T19:00:05.000Z',
  '{"nativeThreadRef":{"driver":"claudeAgent","nativeId":"s-turns","strength":"strong"}}');
UPDATE orchestration_v2_projection_threads
 SET payload_json = json_set(payload_json, '$.activeProviderThreadId', 'pt-a1') WHERE thread_id = 'thr-a';
"#;

/// A subagent's transcript, with a prompt.
pub const SUBAGENT: &str = r#"{"type":"user","timestamp":"2026-12-16T10:00:05Z","message":{"content":"Look for the failing test"}}
{"type":"assistant","timestamp":"2026-12-16T10:00:06Z","message":{"id":"msg_S","model":"claude-haiku-5","content":[{"type":"text","text":"Found it."}],"usage":{"input_tokens":3,"output_tokens":4}}}
"#;

/// A tar of `files`, as a Box packs one.
pub fn tar_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (path, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(1_800_000_000);
        header.set_cksum();
        tar.append_data(&mut header, path, &data[..]).unwrap();
    }

    tar.into_inner().unwrap()
}

/// T3's database with the fixture's two threads, as SQLite's backup leaves it.
pub async fn t3_database() -> Vec<u8> {
    t3_database_from(T3_SQL).await
}

/// The fixture's T3 database, changed by `sql` after it is made.
pub async fn t3_database_then(sql: &str) -> Vec<u8> {
    t3_database_from(&format!("{T3_SQL}\n{sql}")).await
}

/// A T3 database made by `sql`.
pub async fn t3_database_from(sql: &str) -> Vec<u8> {
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "kitchen-test-t3-{}-{}.sqlite",
        std::process::id(),
        MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&path);
    let options = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();

    bytes
}

/// Every agent's sessions: a Claude Code session with a subagent, a Codex session and T3's two
/// threads.
pub async fn every_agent() -> Vec<u8> {
    tar_of(&[
        (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
        (SUBAGENT_PATH, SUBAGENT.as_bytes().to_vec()),
        (CODEX_PATH, CODEX.as_bytes().to_vec()),
        (T3_PATH, t3_database().await),
    ])
}

pub const AGY_ID: &str = "6b83cb4a-0605-4735-9a6c-0a813c4ea44f";
pub const AGY_PATH: &str = ".gemini/antigravity-cli/conversations/6b83cb4a-0605-4735-9a6c-0a813c4ea44f.db";

/// [`every_agent`] with agy's conversation (#468) too.
pub async fn every_native_agent() -> Vec<u8> {
    tar_of(&[
        (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
        (SUBAGENT_PATH, SUBAGENT.as_bytes().to_vec()),
        (CODEX_PATH, CODEX.as_bytes().to_vec()),
        (T3_PATH, t3_database().await),
        (
            AGY_PATH,
            t3_database_from(include_str!("../fixtures/sessions/agy.sql")).await,
        ),
    ])
}

pub fn sha256_of(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Stores `tar` as the archive's file and gives the archive its sha256, as a delete or a capture
/// does.
pub async fn keep(disk: &FakeDisk, archive: &mut Archive, tar: &[u8]) -> laravel::Result<()> {
    let compressed = zstd::encode_all(tar, 3)?;
    disk.put(&archive.path(), compressed.clone()).await?;
    update!(archive {
        bytes: compressed.len() as u64,
        tar_sha256: sha256_of(tar),
        tar_bytes: tar.len() as u64,
    })
    .await?;

    Ok(())
}

/// Claude Code's two sessions, Codex's, and T3's two threads, each running on one of them
/// ([`PROVIDER_THREADS`]): `thr-a` on Codex's, `thr-sub` on [`TURNS`].
pub async fn turns_and_threads() -> Vec<u8> {
    tar_of(&[
        (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
        (TURNS_PATH, TURNS.as_bytes().to_vec()),
        (CODEX_PATH, CODEX.as_bytes().to_vec()),
        (T3_PATH, t3_database_then(PROVIDER_THREADS).await),
    ])
}
