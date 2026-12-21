//! The session store beside an archive (#519, ADR-0005): a page read through it is the page read
//! through the tar, for every agent; without it the tar is read; an expired archive takes it
//! along.

mod support;

use app::actions::agent_sessions::{detail, index};
use app::actions::archives;
use app::actions::redact::Redactor;
use app::actions::session_store::{self, PART_BYTES};
use app::models::{Agent, AgentSession, Archive};
use laravel::storage::{self, FakeDisk};
use laravel::testing::prelude::*;
use serde_json::json;
use support::cli::*;
use support::sessions::*;

const AGY_PATH: &str = ".gemini/antigravity-cli/conversations/6b83cb4a.db";
const LONG_PATH: &str = ".claude/projects/-home-lena-kitchen/long.jsonl";
const AGY_SQL: &str = include_str!("fixtures/sessions/agy.sql");

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
}

fn week_app() -> Application {
    kitchen().with_env("KITCHEN_ARCHIVE_DAYS", "7").create()
}

/// A Claude Code transcript of a few parts, with lines of every length across the parts' ends.
fn long_transcript() -> Vec<u8> {
    let mut transcript = String::new();
    let mut n = 0;
    while transcript.len() < 3 * PART_BYTES as usize + 12_345 {
        let reply = json!({"type": "assistant", "timestamp": "2026-12-16T09:01:00Z", "message": {"id": format!("m{n}"), "content": [{"type": "text", "text": format!("reply {n} {}", "y".repeat(n % 7_000))}]}});
        transcript.push_str(&format!("{reply}\n"));
        n += 1;
    }

    transcript.into_bytes()
}

/// Lena's deleted Box, with every agent's sessions and a transcript of several parts, indexed.
async fn every_agents_archive(disk: &FakeDisk) -> laravel::Result<Archive> {
    let tar = tar_of(&[
        (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
        (SUBAGENT_PATH, SUBAGENT.as_bytes().to_vec()),
        (CODEX_PATH, CODEX.as_bytes().to_vec()),
        (T3_PATH, t3_database().await),
        (AGY_PATH, t3_database_from(AGY_SQL).await),
        (LONG_PATH, long_transcript()),
    ]);
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    keep(disk, &mut archive, &tar).await?;
    index::run(10).await?;

    Ok(Archive::find(archive.id).await?.expect("the archive"))
}

fn manifest(archive: &Archive) -> String {
    format!("session-store/{}/manifest.json", archive.tar_sha256)
}

/// Every read a page makes of the archive: each session's parts from several offsets, each native
/// session's end, and raw ranges of the long transcript around its parts' ends.
async fn every_read(archive: &Archive) -> laravel::Result<Vec<String>> {
    let known = Redactor::of_archive(archive).await?;
    let mut reads = Vec::new();
    for session in AgentSession::query()
        .filter(AgentSession::archive_id.eq(archive.id))
        .order_by(AgentSession::id.asc())
        .get()
        .await?
    {
        let size = detail::chunk(&session, archive, Some(0), &known).await?.size;
        for from in [0, 1, size / 3, size / 2, size.saturating_sub(1), size, size + 10] {
            let chunk = detail::chunk(&session, archive, Some(from), &known).await?;
            reads.push(format!("{} {from}: {chunk:?}", session.member));
        }
    }
    for (agent, session) in archives::sessions(archive).await? {
        let entries = archives::transcript(archive, agent, &session, &known).await?;
        reads.push(format!("{} end: {entries:?}", session.path));
    }
    for from in [
        0,
        1,
        PART_BYTES - 1,
        PART_BYTES,
        PART_BYTES + 1,
        3 * PART_BYTES,
        9 * PART_BYTES,
    ] {
        for limit in [0, 1, 100, PART_BYTES, 2 * PART_BYTES + 3] {
            let read = archives::member_range(archive, LONG_PATH, from, limit).await?;
            reads.push(format!("range {from} {limit}: {read:?}"));
        }
    }
    reads.push(format!(
        "{:?}",
        archives::member_range(archive, "no/such.jsonl", 0, 10).await?
    ));

    Ok(reads)
}

#[laravel::test(app = simulated_app)]
async fn every_agents_session_reads_the_same_through_the_store_and_through_the_tar(
    app: Application,
) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let archive = every_agents_archive(&disk).await?;
    let agents: Vec<Agent> = AgentSession::query().pluck(AgentSession::agent).await?;
    for agent in [Agent::Claude, Agent::Codex, Agent::Agy, Agent::T3] {
        assert!(agents.contains(&agent), "{agent:?} is indexed");
    }
    disk.assert_exists(&manifest(&archive)).await;

    let through_the_store = every_read(&archive).await?;
    disk.delete_directory("session-store").await?;
    let through_the_tar = every_read(&archive).await?;

    assert_eq!(through_the_store.len(), through_the_tar.len());
    for (store, tar) in through_the_store.iter().zip(&through_the_tar) {
        assert_eq!(store, tar);
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_its_store_an_archive_is_read_from_the_tar_and_the_index_writes_it_again(
    app: Application,
) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let archive = every_agents_archive(&disk).await?;
    disk.delete_directory("session-store").await?;
    let codex = AgentSession::first_where(AgentSession::agent.eq(Agent::Codex))
        .await?
        .expect("the Codex session");
    let known = Redactor::of_archive(&archive).await?;

    let chunk = detail::chunk(&codex, &archive, Some(0), &known).await?;
    assert!(chunk.done && !chunk.entries.is_empty(), "read from the tar: {chunk:?}");

    // A store a read finds half written (no manifest) is no store either.
    disk.put(
        &format!("session-store/{}/0/0.zst", archive.tar_sha256),
        b"half".to_vec(),
    )
    .await?;
    assert_eq!(detail::chunk(&codex, &archive, Some(0), &known).await?, chunk);

    laravel::db::query!("UPDATE archives SET index_version = 2")
        .update()
        .await?;
    index::run(10).await?;
    disk.assert_exists(&manifest(&archive)).await;
    assert_eq!(detail::chunk(&codex, &archive, Some(0), &known).await?, chunk);

    Ok(())
}

#[laravel::test(app = week_app)]
async fn an_expired_archive_takes_its_store_along_and_a_store_no_tar_has_goes(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let archive = every_agents_archive(&disk).await?;
    disk.assert_exists(&manifest(&archive)).await;
    app.travel((6 * 24).hours());
    let mut kept = deleted_archive("lena", "kitchen", 9).await?;
    keep(&disk, &mut kept, &tar_of(&[(CODEX_PATH, CODEX.as_bytes().to_vec())])).await?;
    index::run(10).await?;
    let kept = Archive::find(kept.id).await?.expect("the other archive");
    disk.assert_exists(&manifest(&kept)).await;

    app.travel((2 * 24).hours());
    assert_eq!(archives::expire().await?, 1);

    disk.assert_missing(&manifest(&archive)).await;
    disk.assert_exists(&manifest(&kept)).await;
    assert_eq!(session_store::sweep().await?, 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_store_that_lost_a_part_is_read_from_the_tar(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let archive = every_agents_archive(&disk).await?;
    let through_the_store = every_read(&archive).await?;

    // A sweep that read its list before this tar's row came cuts into the store as it is written.
    for dir in 0..6 {
        let _ = disk
            .delete(&format!("session-store/{}/{dir}/0.zst", archive.tar_sha256))
            .await;
    }
    disk.assert_exists(&manifest(&archive)).await;

    assert_eq!(every_read(&archive).await?, through_the_store);

    Ok(())
}
