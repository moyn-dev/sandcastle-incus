//! The session index: one `AgentSession` per session in an archive or a capture, with its
//! prompts. An archive is (re)read when the index's version is newer than what read it last, or
//! its tar is another than the one read: that is also the backfill of the archives kept before
//! the index existed. Reading again replaces what the index derives and keeps what a person
//! wrote: the rating, the notes and the evaluation. A session that is no longer in the file keeps its
//! row (a capture only grows, `actions::capture_merge`), and an archive that expires takes its
//! sessions with it. The index itself removes only the row of a fork that has nothing of its own,
//! which an older index made, and not when a person wrote about it.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read};

use laravel::cache;
use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::Timestamp;

use super::calls::{self, CallCount};
use super::insights::{self, Facts, Insight};
use super::native::{Native, Store};
use super::{Event, Parsed, TITLE_CHARS, What, agy, claude, codex, metrics, stored_text, t3};
use crate::actions::archives;
use crate::actions::pull_status::{BoxStatus, PullState};
use crate::actions::redact::Redactor;
use crate::actions::session_store;
use crate::models::{
    Agent, AgentSession, AgentSessionCall, AgentSessionInsight, AgentSessionPrompt, AgentSessionRebuild, Archive,
    BoxRecord, TargetState, Via,
};

/// Raise it when what the index derives changes: every archive is read again.
/// 2: agy's conversations (#468).
/// 3: every archive's session store (`session_store`, #519).
/// 4: turns, context, cache rebuilds (#524).
/// 5: what happened in a session (`insights`), pull requests by T3's and GitHub's tools, and no
/// price for a model the table does not name.
/// 6: the calls that failed (`AgentSessionCall`).
/// 7: every call and not only those that failed, and nothing of what a Codex fork copied.
/// 8: since which turn a context is large (`large_since_turn`, #551).
pub const CURRENT_INDEX_VERSION: i64 = 8;

/// How many archives a scheduled run reads.
pub const BATCH: u64 = 10;

/// The most characters of one prompt the index keeps, after redaction.
pub const PROMPT_CHARS: usize = 100_000;

/// How often the index tries a file in a row before it leaves it, with its error, until the file
/// changes. The waits between tries double from `FIRST_WAIT`.
pub const ATTEMPTS: i64 = 5;
const FIRST_WAIT_MINUTES: i64 = 5;

/// The archives and captures whose index is behind and that are not waiting to be tried again,
/// at most `limit`, oldest first. Those whose stored prompts may hold a value the Kitchen learned
/// first come first, but take at most half of `limit` while others are due: a marked one whose
/// redaction keeps failing must not hold up the rest. A marked one waits after a failed read like
/// any other.
pub async fn due(limit: u64) -> laravel::Result<Vec<Archive>> {
    let now = Timestamp::from(laravel::now());
    let waiting_done = || Archive::index_retry_at.is_null() | Archive::index_retry_at.le(now);
    let marked = behind()
        .filter(waiting_done() & Archive::redaction_stale.gt(0))
        .order_by(Archive::id.asc())
        .limit(limit)
        .get()
        .await?;
    let others = behind()
        .filter(waiting_done() & Archive::redaction_stale.eq(0))
        .order_by(Archive::id.asc())
        .limit(limit)
        .get()
        .await?;
    let limit = limit as usize;
    let others_taken = others.len().min(limit - marked.len().min(limit.div_ceil(2)));
    let marked_taken = marked.len().min(limit - others_taken);

    Ok(marked
        .into_iter()
        .take(marked_taken)
        .chain(others.into_iter().take(others_taken))
        .collect())
}

/// How many archives and captures the index is behind on.
pub async fn behind_count() -> laravel::Result<u64> {
    behind().count().await
}

/// How many of these archives and captures the index has not read as they are now and as it reads
/// them now: their sessions are missing, or know less than they could.
pub async fn unread_among(archive_ids: &[u64]) -> laravel::Result<u64> {
    let version = CURRENT_INDEX_VERSION;

    Archive::query()
        .filter(Archive::id.is_in(archive_ids))
        .filter(db::raw!("(index_version < {version} OR indexed_sha256 IS NULL)"))
        .count()
        .await
}

fn behind() -> db::Builder<Archive> {
    let version = CURRENT_INDEX_VERSION;
    Archive::query().filter(db::raw!(
        "(index_version < {version} OR indexed_sha256 IS NULL OR indexed_sha256 <> tar_sha256 \
         OR redaction_stale > 0)"
    ))
}

/// Reads up to `limit` archives whose index is behind. One that cannot be read, whole or in a
/// part, gets its error on its row and is tried again later, `ATTEMPTS` times in all; then it is
/// marked read with its error, until its file changes. Either way it holds up no other.
///
/// A marked archive's stored prompts are redacted again whatever the read did: the sessions read
/// are written anew, and those not read (the file or a part of it cannot be read, or a session is
/// no longer in it) are redacted where they are stored. Then the mark clears, unless it grew
/// meanwhile.
///
/// Returns how many archives it took, read or not. Each one taken leaves `due`, read or waiting,
/// so runs one after another end.
pub async fn run(limit: u64) -> laravel::Result<usize> {
    archives::sweep_scratch();
    if let Err(error) = session_store::sweep().await {
        tracing::warn!(%error, "the session index could not remove the session stores of tars no archive has");
    }
    let mut taken = 0;
    for archive in due(limit).await? {
        let mut redacted = true;
        match archive_sessions(&archive).await {
            Ok(Indexed { unread: None, .. }) => mark_read(&archive, None, None).await?,
            Ok(Indexed { unread: Some(why), .. }) => failed(&archive, why).await?,
            Err(error) => {
                if archive.redaction_stale > 0
                    && let Err(error) = redact_stored(&archive).await
                {
                    tracing::warn!(archive = archive.id, %error, "the session index could not redact an archive's stored prompts again");
                    redacted = false;
                }
                failed(&archive, error.to_string()).await?;
            }
        }
        if redacted && archive.redaction_stale > 0 {
            let (id, marks) = (archive.id, archive.redaction_stale);
            db::query!("UPDATE archives SET redaction_stale = 0 WHERE id = {id} AND redaction_stale = {marks}")
                .update()
                .await?;
        }
        taken += 1;
    }

    Ok(taken)
}

/// The Kitchen learned a value that the stored prompts of the archives and captures named by
/// `which` may hold: their prompts are out of the search until the index read them again.
pub async fn mark_stale(which: Stale<'_>) -> laravel::Result<()> {
    match which {
        Stale::Repository(owner, repo) => {
            db::query!(
                "UPDATE archives SET redaction_stale = redaction_stale + 1 \
                 WHERE lower(owner) = lower({owner}) AND lower(repo) = lower({repo})"
            )
            .update()
            .await?
        }
        Stale::Box(machine) => {
            db::query!(
                "UPDATE archives SET redaction_stale = redaction_stale + 1 \
                 WHERE machine = {machine} AND deleted_at IS NULL"
            )
            .update()
            .await?
        }
        Stale::Archive(id) => {
            db::query!("UPDATE archives SET redaction_stale = redaction_stale + 1 WHERE id = {id}")
                .update()
                .await?
        }
    };

    Ok(())
}

/// Whose stored prompts may hold a value the Kitchen just learned.
#[derive(Debug, Clone, Copy)]
pub enum Stale<'a> {
    /// Every archive and capture of the repository of this owner and name: a secret of it was
    /// stored, changed, or came to the name.
    Repository(&'a str, &'a str),
    /// The capture of the Box of this Machine: a Launch gave it a value.
    Box(&'a str),
    /// One archive: what its Box was given became the archive's.
    Archive(u64),
}

/// Redacts every stored prompt and title of an archive's sessions again, with what the Kitchen
/// knows of it now, without its file.
async fn redact_stored(archive: &Archive) -> laravel::Result<()> {
    let known = redactor(archive).await?;
    db::transaction(async |_tx| {
        for session in AgentSession::query()
            .filter(AgentSession::archive_id.eq(archive.id))
            .get()
            .await?
        {
            redact_session(session, &known).await?;
        }

        Ok(())
    })
    .await
}

/// A session's stored title, prompts and insight, redacted again where they are. A title an older
/// index stored was cut, as a very long prompt is, and can end in the start of a value.
async fn redact_session(mut session: AgentSession, known: &Redactor) -> laravel::Result<()> {
    if let Some(title) = session.title.clone() {
        let mut redacted = known.text(&title);
        if title.chars().count() == TITLE_CHARS {
            redacted = known.without_cut_value(&redacted);
        }
        if redacted != title {
            update!(session { title: Some(redacted) }).await?;
        }
    }
    for mut prompt in AgentSessionPrompt::query()
        .filter(AgentSessionPrompt::agent_session_id.eq(session.id))
        .get()
        .await?
    {
        let mut redacted = known.text(&prompt.text);
        if prompt.text.chars().count() == PROMPT_CHARS {
            redacted = known.without_cut_value(&redacted);
        }
        if redacted != prompt.text {
            update!(prompt { text: redacted }).await?;
        }
    }
    let words = Facts {
        effort: session.effort.clone(),
        permission_mode: session.permission_mode.clone(),
        cli_version: session.cli_version.clone(),
        ..Facts::default()
    }
    .redacted(known);
    update!(session {
        effort: words.effort,
        permission_mode: words.permission_mode,
        cli_version: words.cli_version,
    })
    .await?;
    for mut stored in AgentSessionInsight::query()
        .filter(AgentSessionInsight::agent_session_id.eq(session.id))
        .get()
        .await?
    {
        match Insight::from_stored(&stored.document) {
            Some(insight) => {
                update!(stored {
                    document: insight.redacted(known).to_stored()?
                })
                .await?;
            }
            // Nobody reads it, and what it holds cannot be redacted text by text.
            None => stored.delete().await?,
        }
    }
    let counted = AgentSessionCall::query()
        .filter(AgentSessionCall::agent_session_id.eq(session.id))
        .get()
        .await?;
    // Two names can be one once they are redacted, and a name is there once.
    if counted.iter().any(|call| known.text(&call.name) != call.name) {
        AgentSessionCall::query()
            .filter(AgentSessionCall::agent_session_id.eq(session.id))
            .delete()
            .await?;
        for call in calls::merged(counted.into_iter().map(|call| CallCount {
            name: known.text(&call.name),
            calls: call.calls,
            failures: call.failures,
        })) {
            create!(AgentSessionCall {
                agent_session_id: session.id,
                name: call.name,
                calls: call.calls,
                failures: call.failures,
            })
            .await?;
        }
    }

    Ok(())
}

async fn redactor(archive: &Archive) -> laravel::Result<Redactor> {
    match live_record(archive).await? {
        Some(record) => Redactor::of_box(&record).await,
        None => Redactor::of_archive(archive).await,
    }
}

/// What one read of an archive found: how many sessions, and what part of the file could not be
/// read, with why.
pub struct Indexed {
    pub sessions: usize,
    pub unread: Option<String>,
}

/// Indexes every session of one archive or capture that can be read, after it wrote the tar's
/// session store (`session_store::write`) if there is none. A part that cannot be read, T3's
/// database, costs its own sessions alone.
pub async fn archive_sessions(archive: &Archive) -> laravel::Result<Indexed> {
    session_store::write(archive).await?;
    let record = live_record(archive).await?;
    let known = redactor(archive).await?;
    let merged = known_merged(record.as_ref()).await;

    let scratch = archives::Scratch::new(&format!("index-{}", archive.id))?;
    let copies = scratch.dir().to_path_buf();
    let read = archives::read_tar(&archive.path(), move |tar| {
        let mut found = Vec::new();
        let mut untouched_forks = Vec::new();
        let mut databases = Vec::new();
        let mut conversations = Vec::new();
        for entry in tar.entries()? {
            let mut entry = entry?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path()?.to_string_lossy().into_owned();
            if t3::is_database(&path) {
                let copy = copies.join(format!("{}.sqlite", databases.len()));
                io::copy(&mut entry, &mut std::fs::File::create(&copy)?)?;
                databases.push((path, copy));
            } else if let Some((
                Native {
                    store: Store::Steps, ..
                },
                _,
            )) = Native::at(&path)
            {
                let copy = copies.join(format!("agy-{}.db", conversations.len()));
                io::copy(&mut entry, &mut std::fs::File::create(&copy)?)?;
                conversations.push((path, copy));
            } else if let Some(mut reader) = claude::Reader::at(&path) {
                each_line(&mut entry, |line| reader.line(line))?;
                if reader.is_untouched_fork() {
                    untouched_forks.push(path);
                    continue;
                }
                found.extend(reader.finish());
            } else if let Some(mut reader) = codex::Reader::at(&path) {
                each_line(&mut entry, |line| reader.line(line))?;
                if reader.is_untouched_fork() {
                    untouched_forks.push(path);
                    continue;
                }
                found.extend(reader.finish());
            }
        }
        Ok((found, untouched_forks, databases, conversations))
    })
    .await;
    let (mut found, untouched_forks, mut databases, conversations) = read?;

    // The Box's database first, then the kept copies, newest first: a thread is read from the
    // newest database that has it.
    databases.sort_by(|(a, _), (b, _)| (a != t3::DATABASE).cmp(&(b != t3::DATABASE)).then(b.cmp(a)));
    let mut unread = None;
    for (path, copy) in &conversations {
        match agy::read(copy).await {
            Ok(steps) => found.extend(agy::parse(path, &steps)),
            Err(error) => unread = Some(format!("agy's conversation {path} could not be read: {error}")),
        }
    }
    let mut threads_seen = HashSet::new();
    for (database, copy) in &databases {
        match t3::read(copy).await {
            Ok(threads) => {
                for (thread, items) in &threads {
                    if !threads_seen.insert(thread.id.clone()) {
                        continue;
                    }
                    if let Some(mut parsed) = t3::parse(thread, items) {
                        parsed.member = t3::member(database, &thread.id);
                        found.push(parsed);
                    }
                }
            }
            Err(error) => unread = Some(format!("T3's database {database} could not be read: {error}")),
        }
    }
    drop(scratch);

    write(archive, &mut found, &untouched_forks, &known, merged).await?;

    Ok(Indexed {
        sessions: found.len(),
        unread,
    })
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

/// The index is done with this file: read, or given up on with `error` until `retry_at`.
async fn mark_read(archive: &Archive, error: Option<String>, retry_at: Option<Timestamp>) -> laravel::Result<()> {
    let mut archive = archive.clone();
    update!(archive {
        index_version: CURRENT_INDEX_VERSION,
        indexed_sha256: Some(archive.tar_sha256.clone()),
        index_attempts: 0,
        index_error: error,
        index_retry_at: retry_at,
    })
    .await?;

    Ok(())
}

/// A read that failed: tried again after a wait that doubles each time, until `ATTEMPTS`.
async fn failed(archive: &Archive, error: String) -> laravel::Result<()> {
    tracing::warn!(archive = archive.id, %error, "the session index could not read an archive");
    let attempts = archive.index_attempts + 1;
    let wait = FIRST_WAIT_MINUTES << (attempts.min(ATTEMPTS) - 1);
    let retry_at = Timestamp::from(laravel::now()) + wait.minutes();
    if attempts >= ATTEMPTS {
        // A marked archive stays behind for its mark, and still waits before it is tried again.
        return mark_read(archive, Some(error), Some(retry_at)).await;
    }
    let mut archive = archive.clone();
    update!(archive {
        index_attempts: attempts,
        index_error: Some(error),
        index_retry_at: Some(retry_at),
    })
    .await?;

    Ok(())
}

/// Writes the archive's sessions in one transaction: a session found again keeps its row, its
/// id and what a person wrote about it; one that is not found again keeps its row, its title and
/// prompts redacted again with what the Kitchen knows now.
async fn write(
    archive: &Archive,
    found: &mut [Parsed],
    untouched_forks: &[String],
    known: &Redactor,
    merged: bool,
) -> laravel::Result<()> {
    let now = Timestamp::from(laravel::now());
    db::transaction(async |_tx| {
        let mut existing: HashMap<(String, String), AgentSession> = AgentSession::query()
            .filter(AgentSession::archive_id.eq(archive.id))
            .get()
            .await?
            .into_iter()
            .map(|session| ((session.agent.word().to_owned(), session.session_key.clone()), session))
            .collect();
        let members: HashMap<(String, String), String> = existing
            .iter()
            .map(|(key, session)| (key.clone(), session.member.clone()))
            .collect();
        unique_keys(found, &members);
        put_untouched_forks_aside(found, untouched_forks, &mut existing, known).await?;
        follow_files(found, &mut existing).await?;
        let in_t3 = in_t3(found, existing.values());

        for parsed in found.iter() {
            let metrics = metrics::of(&parsed.events);
            let (facts, insight) = insights::of(parsed, &metrics);
            let facts = facts.redacted(known);
            let via = match in_t3.contains(&parsed.key) || parsed.agent == Agent::T3 {
                true => Via::T3,
                false => Via::Direct,
            };
            let title = parsed.title.as_deref().map(|title| stored_text(known, title));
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
                        turns: metrics.turns,
                        context_tokens: metrics.context_tokens,
                        peak_context_tokens: metrics.peak_context_tokens,
                        large_since_turn: metrics.large_since_turn,
                        cache_read_tokens: metrics.cache_read_tokens,
                        cache_write_tokens: metrics.cache_write_tokens,
                        rebuilds: metrics.rebuilds.len() as i64,
                        last_turn_cost_usd: metrics.last_turn_cost_usd,
                        turn_cost_usd: metrics.turn_cost_usd,
                        over_200k_share: metrics.over_200k_share,
                        native_key: parsed.native_key.clone(),
                        via: Some(via),
                        effort: facts.effort.clone(),
                        permission_mode: facts.permission_mode.clone(),
                        plan_mode: facts.plan_mode,
                        cli_version: facts.cli_version.clone(),
                        model_seconds: facts.model_seconds,
                        tool_seconds: facts.tool_seconds,
                        waiting_seconds: facts.waiting_seconds,
                        interruptions: facts.interruptions,
                        tested: facts.tested,
                        loops: Some(facts.loops),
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
                        turns: metrics.turns,
                        context_tokens: metrics.context_tokens,
                        peak_context_tokens: metrics.peak_context_tokens,
                        large_since_turn: metrics.large_since_turn,
                        cache_read_tokens: metrics.cache_read_tokens,
                        cache_write_tokens: metrics.cache_write_tokens,
                        rebuilds: metrics.rebuilds.len() as i64,
                        last_turn_cost_usd: metrics.last_turn_cost_usd,
                        turn_cost_usd: metrics.turn_cost_usd,
                        over_200k_share: metrics.over_200k_share,
                        native_key: parsed.native_key.clone(),
                        via: Some(via),
                        effort: facts.effort.clone(),
                        permission_mode: facts.permission_mode.clone(),
                        plan_mode: facts.plan_mode,
                        cli_version: facts.cli_version.clone(),
                        model_seconds: facts.model_seconds,
                        tool_seconds: facts.tool_seconds,
                        waiting_seconds: facts.waiting_seconds,
                        interruptions: facts.interruptions,
                        tested: facts.tested,
                        loops: Some(facts.loops),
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

            AgentSessionRebuild::query()
                .filter(AgentSessionRebuild::agent_session_id.eq(session.id))
                .delete()
                .await?;
            for rebuild in &metrics.rebuilds {
                create!(AgentSessionRebuild {
                    agent_session_id: session.id,
                    at: rebuild.at,
                    context_tokens: rebuild.context_tokens,
                    cache_write_tokens: rebuild.cache_write_tokens,
                    seconds_since_previous: rebuild.seconds_since_previous,
                })
                .await?;
            }

            AgentSessionInsight::query()
                .filter(AgentSessionInsight::agent_session_id.eq(session.id))
                .delete()
                .await?;
            create!(AgentSessionInsight {
                agent_session_id: session.id,
                document: insight.redacted(known).to_stored()?,
            })
            .await?;

            AgentSessionCall::query()
                .filter(AgentSessionCall::agent_session_id.eq(session.id))
                .delete()
                .await?;
            for call in call_counts(&parsed.events, known) {
                create!(AgentSessionCall {
                    agent_session_id: session.id,
                    name: call.name,
                    calls: call.calls,
                    failures: call.failures,
                })
                .await?;
            }
        }
        for (_, session) in existing {
            redact_session(session, known).await?;
        }

        Ok(())
    })
    .await
}

/// How often a session made each call and how often that failed, the names redacted.
fn call_counts(events: &[Event], known: &Redactor) -> Vec<CallCount> {
    let mut of_input: HashMap<(&str, &str), String> = HashMap::new();
    let mut names: HashMap<&str, String> = HashMap::new();
    let mut counts = Vec::new();
    for event in events {
        match &event.what {
            What::Tool { id, name, input, .. } => {
                let name = of_input
                    .entry((name, input))
                    .or_insert_with(|| calls::call_name(name, input))
                    .clone();
                // A call without an end was still made.
                if let Some(name) = names.insert(id, name) {
                    counts.push((name, 0));
                }
            }
            // A call has one end.
            What::Result { id, error, .. } => {
                let Some(name) = names.remove(id.as_str()) else {
                    continue;
                };
                match error {
                    Some(error) if calls::is_unknown_tool(error) => counts.push((calls::UNKNOWN_TOOL.to_owned(), 1)),
                    error => counts.push((name, i64::from(error.is_some()))),
                }
            }
            _ => {}
        }
    }
    counts.extend(names.into_values().map(|name| (name, 0)));

    calls::merged(counts.into_iter().map(|(name, failures)| CallCount {
        name: known.text(&name),
        calls: 1,
        failures,
    }))
}

/// Removes the rows of forks that have nothing of their own, which an older index made. One that a person
/// wrote about, or had evaluated, stays, but not under the key of a session that was found: that is the
/// original's.
async fn put_untouched_forks_aside(
    found: &[Parsed],
    untouched_forks: &[String],
    existing: &mut HashMap<(String, String), AgentSession>,
    known: &Redactor,
) -> laravel::Result<()> {
    let rows: Vec<(String, String)> = existing
        .iter()
        .filter(|(_, session)| untouched_forks.contains(&session.member))
        .map(|(key, _)| key.clone())
        .collect();
    for key in rows {
        let Some(mut session) = existing.remove(&key) else {
            continue;
        };
        if session.rating.is_none() && session.notes.is_none() && session.evaluation.is_none() {
            forget_sessions(&[session.id]).await?;
            continue;
        }
        if found
            .iter()
            .any(|parsed| parsed.agent == session.agent && parsed.key == session.session_key)
        {
            let own = format!("{}@{}", session.session_key, session.member);
            update!(session { session_key: own }).await?;
        }
        redact_session(session, known).await?;
    }

    Ok(())
}

/// Gives the row of each Codex file the key its session has now. An index before version 7 gave a fork
/// the key of its original, or made it `<key>@<file>`: its row, and what a person wrote there, is
/// still the fork's, and the original's is the original's.
async fn follow_files(found: &[Parsed], existing: &mut HashMap<(String, String), AgentSession>) -> laravel::Result<()> {
    let keys: HashMap<&str, &str> = found
        .iter()
        .filter(|parsed| parsed.agent == Agent::Codex)
        .map(|parsed| (parsed.member.as_str(), parsed.key.as_str()))
        .collect();
    let mut moved: Vec<((String, String), &str)> = existing
        .iter()
        .filter(|(_, session)| session.agent == Agent::Codex)
        .filter_map(|(key, session)| Some((key.clone(), *keys.get(session.member.as_str())?)))
        .filter(|((_, was), now)| was != now)
        .collect();
    // Another file, no longer there, had the key: its row keeps it.
    // One that stays for that keeps its own key from others.
    loop {
        let leaving: HashSet<(String, String)> = moved.iter().map(|(was, _)| was.clone()).collect();
        moved.retain(|(_, now)| {
            let key = (Agent::Codex.word().to_owned(), (*now).to_owned());
            !existing.contains_key(&key) || leaving.contains(&key)
        });
        if moved.len() == leaving.len() {
            break;
        }
    }
    // Two rows can swap their keys, and no two rows may have one key at any time.
    let mut rows = Vec::new();
    for (key, now) in moved {
        if let Some(mut session) = existing.remove(&key) {
            let between = format!("moved:{}", session.id);
            update!(session { session_key: &between }).await?;
            rows.push((session, now));
        }
    }
    for (mut session, now) in rows {
        update!(session { session_key: now }).await?;
        existing.insert((session.agent.word().to_owned(), now.to_owned()), session);
    }

    Ok(())
}

/// The keys of the sessions that ran in T3: those a T3 thread of the archive ran on, and their
/// subagents. A thread that is no longer in the file still counts, by its row.
fn in_t3<'a>(found: &[Parsed], existing: impl Iterator<Item = &'a AgentSession>) -> HashSet<String> {
    let mut keys: HashSet<String> = found
        .iter()
        .flat_map(|parsed| parsed.ran_on.iter().chain(&parsed.native_key))
        .cloned()
        .chain(existing.filter_map(|session| session.native_key.clone()))
        .collect();
    let subagents: Vec<String> = found
        .iter()
        .filter(|parsed| parsed.parent_key.as_ref().is_some_and(|parent| keys.contains(parent)))
        .map(|parsed| parsed.key.clone())
        .collect();
    keys.extend(subagents);

    keys
}

/// Makes each session's key unique in its archive, for its agent. Two sessions of one key, such
/// as one Claude Code file name in two project directories, keep it for the one whose file the
/// index has under that key already, else for the first by its file; the others are
/// `<key>@<file>`. A subagent's parent key then names the parent beside its own file.
fn unique_keys(found: &mut [Parsed], members: &HashMap<(String, String), String>) {
    found.sort_by(|a, b| (a.agent.word(), &a.member).cmp(&(b.agent.word(), &b.member)));
    let mut by_key: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (at, parsed) in found.iter().enumerate() {
        by_key
            .entry((parsed.agent.word().to_owned(), parsed.key.clone()))
            .or_default()
            .push(at);
    }

    // What each original key became, by the file it is in.
    let mut renamed: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
    for (key, ats) in &by_key {
        if ats.len() < 2 {
            continue;
        }
        let keeper = members
            .get(key)
            .and_then(|member| ats.iter().find(|&&at| &found[at].member == member))
            .unwrap_or(&ats[0]);
        let keeper = *keeper;
        for &at in ats {
            let parsed = &mut found[at];
            if at != keeper {
                parsed.key = format!("{}@{}", parsed.key, parsed.member);
            }
            renamed
                .entry(key.clone())
                .or_default()
                .push((parsed.member.clone(), parsed.key.clone()));
        }
    }

    for parsed in found.iter_mut() {
        let Some(parent) = &parsed.parent_key else {
            continue;
        };
        let Some(candidates) = renamed.get(&(parsed.agent.word().to_owned(), parent.clone())) else {
            continue;
        };
        if let Some((_, key)) = candidates.iter().find(|(member, _)| {
            parsed
                .member
                .starts_with(&format!("{}/", member.trim_end_matches(".jsonl")))
        }) {
            parsed.parent_key = Some(key.clone());
        }
    }
}

/// Removes the index of an archive that goes.
pub async fn forget(archive_id: u64) -> laravel::Result<()> {
    let ids: Vec<u64> = AgentSession::query()
        .filter(AgentSession::archive_id.eq(archive_id))
        .pluck(AgentSession::id)
        .await?;

    forget_sessions(&ids).await
}

async fn forget_sessions(ids: &[u64]) -> laravel::Result<()> {
    AgentSessionPrompt::query()
        .filter(AgentSessionPrompt::agent_session_id.is_in(ids))
        .delete()
        .await?;
    AgentSessionRebuild::query()
        .filter(AgentSessionRebuild::agent_session_id.is_in(ids))
        .delete()
        .await?;
    AgentSessionInsight::query()
        .filter(AgentSessionInsight::agent_session_id.is_in(ids))
        .delete()
        .await?;
    AgentSessionCall::query()
        .filter(AgentSessionCall::agent_session_id.is_in(ids))
        .delete()
        .await?;
    AgentSession::query()
        .filter(AgentSession::id.is_in(ids))
        .delete()
        .await?;

    Ok(())
}
