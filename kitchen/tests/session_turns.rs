//! The session index's turns (#524): context size, cache use and cost per model call, the turns
//! that built the cache again, and which Claude Code or Codex session a T3 thread runs on.

mod support;

use app::actions::agent_sessions::index;
use app::models::{Agent, AgentSession, AgentSessionRebuild, Archive};
use laravel::storage;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use support::cli::*;
use support::sessions::*;

const TURNS: &str = include_str!("fixtures/sessions/claude-turns.jsonl");
const TURNS_PATH: &str = ".claude/projects/-home-lena-kitchen/s-turns.jsonl";

/// T3's two threads with the provider threads they ran on: `thr-a` names its active one, which is
/// not its newest; `thr-sub` names none, so its newest counts.
const PROVIDER_THREADS: &str = r#"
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

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
}

async fn session(archive: &Archive, agent: Agent, key: &str) -> laravel::Result<AgentSession> {
    Ok(AgentSession::query()
        .filter(AgentSession::archive_id.eq(archive.id))
        .get()
        .await?
        .into_iter()
        .find(|session| session.agent == agent && session.session_key == key)
        .expect("the session"))
}

async fn rebuilds_of(session: &AgentSession) -> laravel::Result<Vec<AgentSessionRebuild>> {
    AgentSessionRebuild::query()
        .filter(AgentSessionRebuild::agent_session_id.eq(session.id))
        .get()
        .await
}

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|actual| (actual - expected).abs() < 1e-9)
}

#[laravel::test(app = simulated_app)]
async fn each_session_is_indexed_with_its_turns_and_rebuilds_once(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    let tar = |turns: &str, t3: Vec<u8>| {
        tar_of(&[
            (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
            (TURNS_PATH, turns.as_bytes().to_vec()),
            (CODEX_PATH, CODEX.as_bytes().to_vec()),
            (T3_PATH, t3),
        ])
    };
    keep(
        &disk,
        &mut archive,
        &tar(TURNS, t3_database_then(PROVIDER_THREADS).await),
    )
    .await?;

    assert_eq!(index::run(10).await?, 1);

    let claude = session(&archive, Agent::Claude, "s-turns").await?;
    assert_eq!((claude.input_tokens, claude.output_tokens), (303_030, 1_100));
    assert_eq!(claude.turns, 5);
    assert_eq!((claude.context_tokens, claude.peak_context_tokens), (30_005, 210_005));
    assert_eq!((claude.cache_read_tokens, claude.cache_write_tokens), (220_000, 83_000));
    assert_eq!(claude.rebuilds, 1);
    assert!(close(claude.last_turn_cost_usd, 0.241_02));
    assert!(close(claude.turn_cost_usd, 0.697_12 / 5.0));
    assert!(close(claude.over_200k_share, 98_020.0 / 697_120.0));
    assert_eq!(claude.native_key, None);
    let rebuilds = rebuilds_of(&claude).await?;
    let rebuilt: Vec<_> = rebuilds
        .iter()
        .map(|rebuild| {
            (
                rebuild.at,
                rebuild.context_tokens,
                rebuild.cache_write_tokens,
                rebuild.seconds_since_previous,
            )
        })
        .collect();
    let at: Timestamp = "2026-12-20T10:10:01Z".parse().unwrap();
    assert_eq!(rebuilt, [(Some(at), 22_005, 22_000, Some(540))]);

    let first = session(&archive, Agent::Claude, "s-1").await?;
    assert_eq!(
        (first.input_tokens, first.output_tokens),
        (1110 + 1112, 12),
        "totals as before"
    );
    assert_eq!((first.turns, first.peak_context_tokens), (2, 1112));

    let codex = session(&archive, Agent::Codex, "01a2805a-60b2-7480-a974-0625b714b290").await?;
    assert_eq!(
        (codex.turns, codex.context_tokens, codex.cache_write_tokens),
        (2, 15_832, 0)
    );
    assert_eq!((codex.rebuilds, codex.turn_cost_usd), (0, None));

    let thread = session(&archive, Agent::T3, "thr-a").await?;
    assert_eq!(
        thread.native_key.as_deref(),
        Some("01a2805a-60b2-7480-a974-0625b714b290"),
        "the active provider thread, not the newest"
    );
    assert_eq!(thread.turns, 0);
    let sub = session(&archive, Agent::T3, "thr-sub").await?;
    assert_eq!(sub.native_key.as_deref(), Some("s-turns"), "the newest provider thread");

    let longer = format!(
        "{TURNS}{}\n",
        r#"{"type":"user","timestamp":"2026-12-20T10:13:00.000Z","message":{"content":"Thanks."}}"#
    );
    keep(&disk, &mut archive, &tar(&longer, t3_database().await)).await?;
    assert_eq!(index::run(10).await?, 1);

    let again = session(&archive, Agent::Claude, "s-turns").await?;
    assert_eq!(again.id, claude.id);
    assert_eq!(
        rebuilds_of(&again).await?.len(),
        1,
        "read again, the rebuilds are replaced"
    );
    assert_eq!(
        session(&archive, Agent::T3, "thr-a").await?.native_key,
        None,
        "a database without provider threads names no session"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_archive_read_by_an_older_index_is_read_again(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut archive, &tar_of(&[(TURNS_PATH, TURNS.as_bytes().to_vec())])).await?;
    index::run(10).await?;
    let id = archive.id;
    laravel::db::query!("UPDATE archives SET index_version = 3 WHERE id = {id}")
        .update()
        .await?;
    laravel::db::query!("UPDATE agent_sessions SET turns = 0, rebuilds = 0 WHERE archive_id = {id}")
        .update()
        .await?;

    assert_eq!(index::due(10).await?.len(), 1);
    assert_eq!(index::run(10).await?, 1);

    let backfilled = session(&archive, Agent::Claude, "s-turns").await?;
    assert_eq!((backfilled.turns, backfilled.rebuilds), (5, 1));
    assert_eq!(rebuilds_of(&backfilled).await?.len(), 1);

    Ok(())
}
