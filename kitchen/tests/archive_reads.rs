//! How long a page of an archived session takes, first page against last (#519, ADR-0005).
//!
//! Ignored by default: it builds an archive the size of the largest one the Kitchen kept (B-55's,
//! 21 MB compressed) and reads it many times. Run it in release, as the Kitchen runs:
//!
//! ```sh
//! cd kitchen && cargo test --release --test archive_reads -- --ignored --nocapture
//! ```
//!
//! The archive is synthetic and the same on every run: Claude Code and Codex sessions of
//! realistic JSON lines, an agy conversation, T3's database, and the largest Claude Code session
//! last in the tar, where a read that decompresses from the start pays the most. It prints one
//! line per read with the median, fastest and slowest of `RUNS` runs, and the bytes stored.

mod support;

use std::time::{Duration, Instant};

use app::actions::agent_sessions::{detail, index};
use app::actions::archives;
use app::actions::redact::Redactor;
use app::actions::sessions::READ_BYTES;
use app::models::{Agent, AgentSession, Archive};
use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use laravel::db::sqlx::{self, AssertSqlSafe, Connection};
use laravel::storage;
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;
use support::sessions::*;

const RUNS: usize = 7;
const LARGEST: &str = ".claude/projects/-home-lena-kitchen/big-0001.jsonl";
const AGY_PATH: &str = ".gemini/antigravity-cli/conversations/6b83cb4a.db";
const AGY_SQL: &str = include_str!("fixtures/sessions/agy.sql");

#[laravel::test(app = simulated_app)]
#[ignore = "a measurement: run it with --release --ignored --nocapture"]
async fn the_last_page_of_the_largest_archived_session_against_the_first(app: Application) -> laravel::Result<()> {
    sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let disk = storage::fake("local")?;
    let mut words = Words::new(0x5eed_0519);

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for n in 0..40 {
        files.push((
            format!(".claude/projects/-home-lena-kitchen/s-{n:04}.jsonl"),
            claude_session(&mut words, 600_000),
        ));
    }
    for n in 0..6 {
        files.push((
            format!(".codex/sessions/2026/12/16/rollout-2026-12-16T19-35-{n:02}-01a2805a.jsonl"),
            codex_session(&mut words, 2_500_000),
        ));
    }
    files.push((AGY_PATH.to_owned(), agy_database(3_000).await));
    files.push((T3_PATH.to_owned(), t3_big_database(&mut words, 12_000_000).await));
    files.push((LARGEST.to_owned(), claude_session(&mut words, 95_000_000)));
    let raw: Vec<(&str, Vec<u8>)> = files.iter().map(|(path, data)| (path.as_str(), data.clone())).collect();
    let tar = tar_of(&raw);
    drop(raw);

    let mut archive = deleted_archive("lena", "kitchen", 55).await?;
    keep(&disk, &mut archive, &tar).await?;
    let archive = Archive::find(archive.id).await?.expect("the archive");
    println!(
        "archive: tar {} MB raw, {} MB compressed, {} members; largest session {} MB raw, last",
        tar.len() / 1_000_000,
        archive.bytes / 1_000_000,
        files.len(),
        files.last().map_or(0, |(_, data)| data.len()) / 1_000_000,
    );
    drop(tar);
    drop(files);

    let started = Instant::now();
    index::run(1).await?;
    println!("index: {:.2?}", started.elapsed());
    let archive = Archive::find(archive.id).await?.expect("the archive");
    println!(
        "stored: archive {} bytes, session store {} bytes",
        stored_bytes(&disk, "archives").await?,
        stored_bytes(&disk, "session-store").await?
    );

    let known = Redactor::of_archive(&archive).await?;
    let session = |agent: Agent, key: &'static str| async move {
        AgentSession::first_where(AgentSession::agent.eq(agent) & AgentSession::session_key.eq(key))
            .await
            .map(|found| found.expect(key))
    };
    let largest = session(Agent::Claude, "big-0001").await?;
    let first_claude = session(Agent::Claude, "s-0000").await?;
    let codex = AgentSession::first_where(AgentSession::agent.eq(Agent::Codex))
        .await?
        .expect("codex");
    let agy = AgentSession::first_where(AgentSession::agent.eq(Agent::Agy))
        .await?
        .expect("agy");
    let t3 = AgentSession::first_where(AgentSession::agent.eq(Agent::T3))
        .await?
        .expect("t3");

    let size = detail::chunk(&largest, &archive, Some(0), &known).await?.size;
    let last = size.saturating_sub(READ_BYTES);
    let tail = archives::sessions(&archive)
        .await?
        .into_iter()
        .find(|(_, found)| found.id == "big-0001")
        .expect("the largest session")
        .1;

    println!("read (runs: {RUNS})                                   median     fastest    slowest");
    time("largest Claude session, first page (offset 0)", || {
        detail::chunk(&largest, &archive, Some(0), &known)
    })
    .await?;
    time("largest Claude session, last page", || {
        detail::chunk(&largest, &archive, Some(last), &known)
    })
    .await?;
    time("largest Claude session, first 512 KiB raw (member_range)", || {
        archives::member_range(&archive, LARGEST, 0, READ_BYTES)
    })
    .await?;
    time("largest Claude session, last 512 KiB raw (member_range)", || {
        archives::member_range(&archive, LARGEST, last, READ_BYTES)
    })
    .await?;
    time("largest Claude session, tail (archives::transcript)", || {
        archives::transcript(&archive, Agent::Claude, &tail, &known)
    })
    .await?;
    time("first small Claude session in the tar, first page", || {
        detail::chunk(&first_claude, &archive, Some(0), &known)
    })
    .await?;
    time("Codex session, first page", || {
        detail::chunk(&codex, &archive, Some(0), &known)
    })
    .await?;
    time("agy conversation, first page", || {
        detail::chunk(&agy, &archive, Some(0), &known)
    })
    .await?;
    let agy_last = detail::chunk(&agy, &archive, Some(0), &known)
        .await?
        .size
        .saturating_sub(1);
    time("agy conversation, last page", || {
        detail::chunk(&agy, &archive, Some(agy_last), &known)
    })
    .await?;
    time("T3 thread, first page", || {
        detail::chunk(&t3, &archive, Some(0), &known)
    })
    .await?;
    let t3_last = detail::chunk(&t3, &archive, Some(0), &known)
        .await?
        .size
        .saturating_sub(1);
    time("T3 thread, last page", || {
        detail::chunk(&t3, &archive, Some(t3_last), &known)
    })
    .await?;

    Ok(())
}

async fn time<T, F, Fut>(what: &str, read: F) -> laravel::Result<()>
where
    F: Fn() -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    let mut taken: Vec<Duration> = Vec::with_capacity(RUNS);
    read().await?;
    for _ in 0..RUNS {
        let started = Instant::now();
        read().await?;
        taken.push(started.elapsed());
    }
    taken.sort();
    println!(
        "{what:<54} {:>8.1} ms {:>8.1} ms {:>8.1} ms",
        ms(taken[RUNS / 2]),
        ms(taken[0]),
        ms(taken[RUNS - 1])
    );

    Ok(())
}

fn ms(taken: Duration) -> f64 {
    taken.as_secs_f64() * 1000.0
}

/// Every file under `directory` on the fake disk, in bytes.
async fn stored_bytes(disk: &storage::FakeDisk, directory: &str) -> laravel::Result<u64> {
    use laravel::stream::StreamExt;
    let mut total = 0;
    let mut files = disk.all_files(directory);
    while let Some(path) = files.next().await {
        total += disk.size(&path?).await?;
    }

    Ok(total)
}

/// A deterministic stream of words, ids and code, so the archive compresses as transcripts do.
struct Words {
    state: u64,
    /// Lines that come back, as a file read twice or a command run again do.
    seen: Vec<String>,
}

const VOCABULARY: &[&str] = &[
    "the",
    "a",
    "to",
    "of",
    "and",
    "in",
    "is",
    "it",
    "that",
    "for",
    "on",
    "with",
    "as",
    "this",
    "be",
    "test",
    "file",
    "function",
    "error",
    "build",
    "run",
    "fix",
    "change",
    "return",
    "value",
    "string",
    "type",
    "struct",
    "impl",
    "async",
    "await",
    "let",
    "mut",
    "match",
    "Some",
    "None",
    "Ok",
    "Err",
    "self",
    "pub",
    "fn",
    "use",
    "crate",
    "archive",
    "session",
    "Box",
    "Kitchen",
    "launch",
    "branch",
    "commit",
    "push",
    "pull",
    "request",
    "review",
    "read",
    "write",
    "page",
    "offset",
    "bytes",
    "line",
    "record",
    "transcript",
    "index",
    "store",
    "tar",
    "zstd",
    "now",
    "then",
    "first",
    "last",
    "next",
    "because",
    "when",
    "only",
    "every",
    "which",
    "what",
    "where",
    "how",
    "check",
    "passes",
    "fails",
    "cargo",
    "clippy",
    "fmt",
    "npm",
    "node",
    "src/actions/archives.rs",
    "tests/sessions.rs",
    "kitchen/AGENTS.md",
    "let's",
    "I'll",
    "looks",
    "good",
    "should",
    "would",
    "could",
    "add",
    "remove",
    "update",
    "rename",
    "move",
    "keep",
    "drop",
    "clone",
    "into",
    "from",
    "map",
    "filter",
    "collect",
    "iter",
    "len",
    "is_empty",
    "unwrap",
    "expect",
    "Result<()>",
    "Vec<u8>",
    "Option<String>",
    "u64",
    "{",
    "}",
    "(",
    ")",
    ";",
    "=>",
    "->",
    "::",
    "&",
    "&mut",
    "//",
    "#[test]",
    "assert_eq!",
    "println!",
    "format!",
];

impl Words {
    fn new(seed: u64) -> Self {
        Self {
            state: seed,
            seen: Vec::new(),
        }
    }

    fn next(&mut self) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        self.state
    }

    /// About `words` words: lines of eight, fifteen in sixteen of them a line seen before.
    fn text(&mut self, words: usize) -> String {
        let mut text = String::with_capacity(words * 7);
        while text.len() < words * 6 {
            let again = self.seen.len() > 64 && !self.next().is_multiple_of(16);
            let line = if again {
                let at = (self.next() % self.seen.len() as u64) as usize;
                self.seen[at].clone()
            } else {
                let line: Vec<&str> = (0..8)
                    .map(|_| VOCABULARY[(self.next() % VOCABULARY.len() as u64) as usize])
                    .collect();
                let line = line.join(" ");
                if self.seen.len() < 4_000 {
                    self.seen.push(line.clone());
                }
                line
            };
            text.push_str(&line);
            text.push('\n');
        }
        text
    }

    fn id(&mut self) -> String {
        format!("{:016x}{:08x}", self.next(), self.next() as u32)
    }
}

/// A Claude Code session of about `bytes`: prompts, thinking, tool calls with long results and
/// replies, as Claude Code writes them.
fn claude_session(words: &mut Words, bytes: usize) -> Vec<u8> {
    let mut out = String::with_capacity(bytes + 100_000);
    let mut second = 0;
    while out.len() < bytes {
        second += 1;
        let at = format!(
            "2026-12-16T{:02}:{:02}:{:02}.000Z",
            (second / 3600) % 24,
            (second / 60) % 60,
            second % 60
        );
        let id = words.id();
        let usage = json!({"input_tokens": words.next() % 100, "cache_creation_input_tokens": words.next() % 5000, "cache_read_input_tokens": words.next() % 200_000, "output_tokens": words.next() % 2000});
        let line = match words.next() % 6 {
            0 => {
                json!({"type": "user", "uuid": words.id(), "timestamp": at, "message": {"role": "user", "content": words.text(40)}})
            }
            1 => {
                json!({"type": "assistant", "uuid": words.id(), "timestamp": at, "message": {"id": id, "model": "claude-opus-5-5", "role": "assistant", "content": [{"type": "thinking", "thinking": words.text(120), "signature": words.id()}], "usage": usage}})
            }
            2 => {
                json!({"type": "assistant", "uuid": words.id(), "timestamp": at, "message": {"id": id, "model": "claude-opus-5-5", "role": "assistant", "content": [{"type": "tool_use", "id": format!("toolu_{}", words.id()), "name": "Bash", "input": {"command": format!("cargo test {}", words.text(3)), "description": words.text(6)}}], "usage": usage}})
            }
            3 | 4 => {
                json!({"type": "user", "uuid": words.id(), "timestamp": at, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("toolu_{}", words.id()), "is_error": words.next().is_multiple_of(9), "content": words.text(900)}]}, "toolUseResult": {"stdout": words.text(300), "stderr": "", "interrupted": false}})
            }
            _ => {
                json!({"type": "assistant", "uuid": words.id(), "timestamp": at, "message": {"id": id, "model": "claude-opus-5-5", "role": "assistant", "content": [{"type": "text", "text": words.text(150)}], "usage": usage}})
            }
        };
        out.push_str(&line.to_string());
        out.push('\n');
    }

    out.into_bytes()
}

/// A Codex rollout of about `bytes`.
fn codex_session(words: &mut Words, bytes: usize) -> Vec<u8> {
    let mut out = String::new();
    out.push_str(&json!({"timestamp": "2026-12-16T19:35:36.000Z", "type": "session_meta", "payload": {"id": "01a2805a-60b2-7480-a974-0625b714b290", "timestamp": "2026-12-16T19:35:36.000Z", "cwd": "/work"}}).to_string());
    out.push('\n');
    out.push_str(&json!({"timestamp": "2026-12-16T19:35:37.000Z", "type": "turn_context", "payload": {"model": "gpt-5.5", "cwd": "/work"}}).to_string());
    out.push('\n');
    while out.len() < bytes {
        let call = format!("c{}", words.id());
        let line = match words.next() % 4 {
            0 => {
                json!({"timestamp": "2026-12-16T19:35:38.000Z", "type": "event_msg", "payload": {"type": "user_message", "message": words.text(40), "images": []}})
            }
            1 => {
                json!({"timestamp": "2026-12-16T19:35:40.000Z", "type": "response_item", "payload": {"type": "function_call", "name": "shell", "arguments": json!({"command": ["bash", "-lc", words.text(4)]}).to_string(), "call_id": call}})
            }
            2 => {
                json!({"timestamp": "2026-12-16T19:35:41.000Z", "type": "response_item", "payload": {"type": "function_call_output", "call_id": call, "output": json!({"output": words.text(700), "metadata": {"exit_code": 0, "duration_seconds": 0.5}}).to_string()}})
            }
            _ => {
                json!({"timestamp": "2026-12-16T19:35:42.000Z", "type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": words.text(120)}]}})
            }
        };
        out.push_str(&line.to_string());
        out.push('\n');
    }

    out.into_bytes()
}

/// agy's conversation of the fixture, its steps repeated to `steps`.
async fn agy_database(steps: u64) -> Vec<u8> {
    let mut sql = AGY_SQL.to_owned();
    sql.push_str(&format!(
        "\nWITH RECURSIVE n(k) AS (SELECT 1 UNION ALL SELECT k + 1 FROM n WHERE k < {steps})
         INSERT INTO steps (idx, step_type, status, has_subtrajectory, error_details, step_payload, step_format)
         SELECT (SELECT max(idx) FROM steps) + k, step_type, status, has_subtrajectory, error_details, step_payload, step_format
         FROM n JOIN steps ON steps.idx = (k % 11);"
    ));
    database(&sql).await
}

/// T3's database with the fixture's tables, twenty threads and turn items to about `bytes`.
async fn t3_big_database(words: &mut Words, bytes: usize) -> Vec<u8> {
    let mut sql = String::from(include_str!("fixtures/sessions/t3.sql"));
    let mut written = 0;
    let mut ordinal = 100;
    sql.push_str("\nBEGIN;\n");
    for thread in 0..20 {
        sql.push_str(&format!(
            "INSERT INTO orchestration_v2_projection_threads VALUES ('thr-big-{thread}', 'Thread {thread}', 'codex', '2026-12-16T19:00:00.000Z', '2026-12-16T19:00:09.000Z', '{{\"modelSelection\":{{\"instanceId\":\"codex\",\"model\":\"gpt-5.5\"}},\"lineage\":{{\"parentThreadId\":null}}}}');\n"
        ));
    }
    while written < bytes {
        ordinal += 1;
        let thread = words.next() % 20;
        let payload = match words.next() % 3 {
            0 => json!({"createdBy": "user", "text": words.text(40)}),
            1 => json!({"input": words.text(5), "output": words.text(600)}),
            _ => json!({"text": words.text(150)}),
        }
        .to_string()
        .replace('\'', "''");
        let kind = ["user_message", "command_execution", "assistant_message"][(ordinal % 3) as usize];
        written += payload.len();
        sql.push_str(&format!(
            "INSERT INTO orchestration_v2_projection_turn_items VALUES ('ib{ordinal}', 'thr-big-{thread}', {ordinal}, '{kind}', 'completed', '2026-12-16T19:00:00.000Z', '{payload}');\n"
        ));
    }
    sql.push_str("COMMIT;\n");
    database(&sql).await
}

async fn database(sql: &str) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("kitchen-bench-{}-{}.sqlite", std::process::id(), sql.len()));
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
