//! The session index: one `AgentSession` per session in an archive or a capture, with its
//! prompts. An archive is (re)read when the index's version is newer than what read it last, or
//! its tar is another than the one read: that is also the backfill of the archives kept before
//! the index existed. Reading again replaces what the index derives and keeps what a person
//! wrote: the rating, the notes and the evaluation.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::path::PathBuf;

use laravel::cache;
use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;

use super::{Parsed, TITLE_CHARS, What, claude, codex, metrics, t3};
use crate::actions::archives;
use crate::actions::pull_status::{BoxStatus, PullState};
use crate::actions::redact::Redactor;
use crate::models::{AgentSession, AgentSessionPrompt, Archive, BoxRecord, TargetState};

/// Raise it when what the index derives changes: every archive is read again.
pub const CURRENT_INDEX_VERSION: i64 = 1;

/// How many archives a scheduled run reads.
pub const BATCH: u64 = 10;

/// The most characters of one prompt the index keeps, after redaction.
pub const PROMPT_CHARS: usize = 100_000;

/// The archives and captures whose index is behind, oldest first, at most `limit`.
pub async fn due(limit: u64) -> laravel::Result<Vec<Archive>> {
    behind().order_by(Archive::id.asc()).limit(limit).get().await
}

/// How many archives and captures the index is behind on.
pub async fn behind_count() -> laravel::Result<u64> {
    behind().count().await
}

fn behind() -> db::Builder<Archive> {
    let version = CURRENT_INDEX_VERSION;
    Archive::query().filter(db::raw!(
        "(index_version < {version} OR indexed_sha256 IS NULL OR indexed_sha256 <> tar_sha256)"
    ))
}

/// Reads up to `limit` archives whose index is behind. An archive that cannot be read is logged
/// and marked read, so it does not hold up the others for good; a new tar reads it again.
pub async fn run(limit: u64) -> laravel::Result<usize> {
    let mut read = 0;
    for archive in due(limit).await? {
        if let Err(error) = archive_sessions(&archive).await {
            tracing::warn!(archive = archive.id, %error, "the session index could not read an archive");
            mark_read(&archive).await?;
        }
        read += 1;
    }

    Ok(read)
}

/// Indexes every session of one archive or capture, and answers how many it found.
pub async fn archive_sessions(archive: &Archive) -> laravel::Result<usize> {
    let record = live_record(archive).await?;
    let known = match &record {
        Some(record) => Redactor::of_box(record).await?,
        None => Redactor::of_archive(archive).await?,
    };
    let merged = known_merged(record.as_ref()).await;

    let scratch = scratch_path(archive);
    let t3_copy = scratch.clone();
    let read = archives::read_tar(&archive.path(), move |tar| {
        let mut found = Vec::new();
        let mut copied = false;
        for entry in tar.entries()? {
            let mut entry = entry?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path()?.to_string_lossy().into_owned();
            if path == t3::DATABASE {
                let mut file = std::fs::File::create(&t3_copy)?;
                io::copy(&mut entry, &mut file)?;
                copied = true;
            } else if let Some(mut reader) = claude::Reader::at(&path) {
                each_line(&mut entry, |line| reader.line(line))?;
                found.extend(reader.finish());
            } else if let Some(mut reader) = codex::Reader::at(&path) {
                each_line(&mut entry, |line| reader.line(line))?;
                found.extend(reader.finish());
            }
        }
        Ok((found, copied))
    })
    .await;
    let (mut found, copied) = match read {
        Ok(read) => read,
        Err(error) => {
            let _ = std::fs::remove_file(&scratch);
            return Err(error);
        }
    };
    if copied {
        let threads = t3::read(&scratch).await;
        let _ = std::fs::remove_file(&scratch);
        found.extend(threads?.iter().filter_map(|(thread, items)| t3::parse(thread, items)));
    }

    let count = found.len();
    write(archive, &found, &known, merged).await?;

    Ok(count)
}

/// The Box's record, for a capture of a Box that still exists: its sessions are redacted with
/// what the Box was given, which is still under its name.
pub async fn live_record(archive: &Archive) -> laravel::Result<Option<BoxRecord>> {
    if archive.deleted_at.is_some() {
        return Ok(None);
    }
    let Some(box_id) = archive.box_id else {
        return Ok(None);
    };

    BoxRecord::find(box_id).await
}

/// Whether the Kitchen knows the Box's pull request was merged: a pull request Box GitHub said
/// was merged, or the newest pull request status the Box list asked of GitHub.
async fn known_merged(record: Option<&BoxRecord>) -> bool {
    let Some(record) = record else {
        return false;
    };
    if record.target_state == Some(TargetState::Merged) {
        return true;
    }
    let Ok(target) = record.target() else {
        return false;
    };
    let Ok(store) = cache::store("database") else {
        return false;
    };
    let status: Option<BoxStatus> = store
        .get(&format!("box-status:{}:{target}", record.machine))
        .await
        .unwrap_or(None);

    status
        .and_then(|status| status.pull)
        .is_some_and(|pull| pull.state == PullState::Merged)
}

/// Where a copy of T3's database is read: a file of its own per archive and process.
fn scratch_path(archive: &Archive) -> PathBuf {
    std::env::temp_dir().join(format!(
        "kitchen-index-{}-{}-{}.sqlite",
        archive.id,
        std::process::id(),
        Timestamp::from(laravel::now()).as_nanosecond()
    ))
}

/// Calls `line` with each line of `reader`, as text, however long it is.
fn each_line(reader: &mut impl Read, mut line: impl FnMut(&str)) -> io::Result<()> {
    let mut reader = BufReader::with_capacity(256 * 1024, reader);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        if reader.read_until(b'\n', &mut buffer)? == 0 {
            return Ok(());
        }
        line(&String::from_utf8_lossy(&buffer));
    }
}

async fn mark_read(archive: &Archive) -> laravel::Result<()> {
    let mut archive = archive.clone();
    update!(archive {
        index_version: CURRENT_INDEX_VERSION,
        indexed_sha256: Some(archive.tar_sha256.clone()),
    })
    .await?;

    Ok(())
}

/// Writes the archive's sessions in one transaction: a session found again keeps its row, its
/// id and what a person wrote about it; one that is gone goes.
async fn write(archive: &Archive, found: &[Parsed], known: &Redactor, merged: bool) -> laravel::Result<()> {
    let now = Timestamp::from(laravel::now());
    db::transaction(async |_tx| {
        let mut existing: HashMap<(String, String), AgentSession> = AgentSession::query()
            .filter(AgentSession::archive_id.eq(archive.id))
            .get()
            .await?
            .into_iter()
            .map(|session| ((session.agent.word().to_owned(), session.session_key.clone()), session))
            .collect();

        for parsed in found {
            let metrics = metrics::of(&parsed.events);
            let title = parsed
                .title
                .as_deref()
                .map(|title| known.text(title).chars().take(TITLE_CHARS).collect::<String>());
            let models = serde_json::to_string(&metrics.models)?;
            let pull_merged = metrics.pull_merged || (merged && (metrics.pull_opened || metrics.pushed_branch));
            let key = (parsed.agent.word().to_owned(), parsed.key.clone());
            let session = match existing.remove(&key) {
                Some(mut session) => {
                    update!(session {
                        box_id: archive.box_id,
                        machine: &archive.machine,
                        owner: &archive.owner,
                        repo: &archive.repo,
                        target_kind: &archive.kind,
                        target_number: archive.number,
                        user_id: archive.user_id,
                        parent_key: parsed.parent_key.clone(),
                        title: title.clone(),
                        models: models.clone(),
                        started_at: metrics.started_at,
                        ended_at: metrics.ended_at,
                        duration_seconds: metrics.duration_seconds,
                        prompts: metrics.prompts,
                        tool_calls: metrics.tool_calls,
                        tool_errors: metrics.tool_errors,
                        retries: metrics.retries,
                        input_tokens: metrics.input_tokens,
                        output_tokens: metrics.output_tokens,
                        cost_usd: metrics.cost_usd,
                        errors: metrics.errors,
                        commits: metrics.commits,
                        pushed_branch: metrics.pushed_branch,
                        pull_opened: metrics.pull_opened,
                        pull_merged: pull_merged,
                        first_commit_seconds: metrics.first_commit_seconds,
                        pull_seconds: metrics.pull_seconds,
                        member: &parsed.member,
                        indexed_at: now,
                    })
                    .await?;
                    session
                }
                None => {
                    create!(AgentSession {
                        archive_id: archive.id,
                        box_id: archive.box_id,
                        machine: &archive.machine,
                        owner: &archive.owner,
                        repo: &archive.repo,
                        target_kind: &archive.kind,
                        target_number: archive.number,
                        user_id: archive.user_id,
                        agent: parsed.agent,
                        session_key: &parsed.key,
                        parent_key: parsed.parent_key.clone(),
                        title: title.clone(),
                        models: models.clone(),
                        started_at: metrics.started_at,
                        ended_at: metrics.ended_at,
                        duration_seconds: metrics.duration_seconds,
                        prompts: metrics.prompts,
                        tool_calls: metrics.tool_calls,
                        tool_errors: metrics.tool_errors,
                        retries: metrics.retries,
                        input_tokens: metrics.input_tokens,
                        output_tokens: metrics.output_tokens,
                        cost_usd: metrics.cost_usd,
                        errors: metrics.errors,
                        commits: metrics.commits,
                        pushed_branch: metrics.pushed_branch,
                        pull_opened: metrics.pull_opened,
                        pull_merged: pull_merged,
                        first_commit_seconds: metrics.first_commit_seconds,
                        pull_seconds: metrics.pull_seconds,
                        member: &parsed.member,
                        indexed_at: now,
                    })
                    .await?
                }
            };

            AgentSessionPrompt::query()
                .filter(AgentSessionPrompt::agent_session_id.eq(session.id))
                .delete()
                .await?;
            let prompts = parsed.events.iter().filter_map(|event| match &event.what {
                What::Prompt(text) => Some((event.at, text)),
                _ => None,
            });
            for (ordinal, (at, text)) in prompts.enumerate() {
                create!(AgentSessionPrompt {
                    agent_session_id: session.id,
                    ordinal: ordinal as i64,
                    at: at,
                    text: known.text(text).chars().take(PROMPT_CHARS).collect::<String>(),
                })
                .await?;
            }
        }

        for (_, gone) in existing {
            AgentSessionPrompt::query()
                .filter(AgentSessionPrompt::agent_session_id.eq(gone.id))
                .delete()
                .await?;
            gone.delete().await?;
        }
        mark_read(archive).await
    })
    .await
}

/// Removes the index of an archive that goes.
pub async fn forget(archive_id: u64) -> laravel::Result<()> {
    let ids: Vec<u64> = AgentSession::query()
        .filter(AgentSession::archive_id.eq(archive_id))
        .pluck(AgentSession::id)
        .await?;
    AgentSessionPrompt::query()
        .filter(AgentSessionPrompt::agent_session_id.is_in(&ids))
        .delete()
        .await?;
    AgentSession::query()
        .filter(AgentSession::archive_id.eq(archive_id))
        .delete()
        .await?;

    Ok(())
}
