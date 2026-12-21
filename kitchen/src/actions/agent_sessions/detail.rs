//! A session's whole transcript, read from its archive or capture a part at a time, so a page
//! shows all of it with no limit on the transcript's size: Claude Code's and Codex's files by
//! byte offset, whole records only (`sessions::follow_with`), agy's conversation by its steps,
//! T3's thread by its turn items.
//! Every part goes through the archive's `Redactor`, as the archive pages do.

use serde::Serialize;
use serde_json::Value;

use super::native::Native;
use super::{agy, codex, t3};
use crate::actions::archives;
use crate::actions::redact::Redactor;
use crate::actions::sessions::{self, READ_BYTES};
use crate::actions::transcript::{self, Entry};
use crate::models::{Agent, AgentSession, Archive};

/// The most entries of a T3 thread one part shows.
pub const T3_ENTRIES: u64 = 300;
/// The most steps of an agy conversation one part shows.
pub const AGY_STEPS: u64 = 300;

/// The most characters of one entry a page shows, as for a running Box's sessions.
const ENTRY_CHARS: usize = sessions::ENTRY_CHARS;

/// One part of a transcript: its entries between `from` and `to`, and where the next part goes
/// on. For Claude Code and Codex the offsets are bytes of the file, for agy steps, for T3 turn
/// items.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Chunk {
    pub from: u64,
    pub to: u64,
    pub size: u64,
    pub entries: Vec<Entry>,
    /// Records longer than a part, passed over.
    pub passed_over: u32,
    /// The transcript ends with this part.
    pub done: bool,
}

/// The part of a session's transcript from `from` on, or without `from` its last part, as a
/// running Box's read gives its tail (`sessions::read`).
pub async fn chunk(
    session: &AgentSession,
    archive: &Archive,
    from: Option<u64>,
    known: &Redactor,
) -> laravel::Result<Chunk> {
    match session.agent {
        Agent::Claude => lines(session, archive, from, known, transcript::entries).await,
        Agent::Codex => lines(session, archive, from, known, codex::entries).await,
        Agent::T3 => thread(session, archive, from, known).await,
        Agent::Agy => steps(session, archive, from, known).await,
    }
}

async fn steps(
    session: &AgentSession,
    archive: &Archive,
    from: Option<u64>,
    known: &Redactor,
) -> laravel::Result<Chunk> {
    let scratch = archives::Scratch::new(&format!("detail-{}", archive.id))?;
    let copy = scratch.path("agy.db");
    let steps = match archives::extract_member(archive, &session.member, copy.clone()).await? {
        true => agy::read(&copy).await,
        false => Ok(Vec::new()),
    };
    drop(scratch);
    let steps = steps?;
    let Some(native) = Native::of(Agent::Agy) else {
        return Ok(empty(from.unwrap_or(0)));
    };
    let size = steps.len() as u64;
    let from = from.unwrap_or(size.saturating_sub(AGY_STEPS)).min(size);
    let to = (from + AGY_STEPS).min(size);
    let entries = steps[from as usize..to as usize]
        .iter()
        .flat_map(|step| native.entries(known, &step.line()))
        .map(|entry| Entry {
            text: clip(&entry.text),
            ..entry
        })
        .collect();

    Ok(Chunk {
        from,
        to,
        size,
        entries,
        passed_over: 0,
        done: to >= size,
    })
}

async fn lines(
    session: &AgentSession,
    archive: &Archive,
    from: Option<u64>,
    known: &Redactor,
    parse: fn(&str) -> Vec<Entry>,
) -> laravel::Result<Chunk> {
    let from = match from {
        Some(from) => from,
        // The tail: the file's size first, then its last part, which may start inside a record.
        None => match archives::member_range(archive, &session.member, u64::MAX, 0).await? {
            Some((size, _)) => size.saturating_sub(READ_BYTES),
            None => return Ok(empty(0)),
        },
    };
    let Some((size, read)) = archives::member_range(archive, &session.member, from, READ_BYTES).await? else {
        return Ok(empty(from));
    };
    let from = from.min(size);
    let (at_line_start, mut body) = match read.split_first() {
        Some((before, rest)) if from > 0 => (*before == b'\n', rest.to_vec()),
        _ => (true, read),
    };
    let full = body.len() as u64 >= READ_BYTES;
    body.truncate(READ_BYTES as usize);
    let reaches_end = from + body.len() as u64 >= size;
    // The file is whole: a last record without a line end is a record.
    if reaches_end && !body.ends_with(b"\n") && !body.is_empty() {
        body.push(b'\n');
    }
    let followed = sessions::follow_with(known, &body, from, at_line_start, full, parse);
    let to = followed.to.min(size);

    Ok(Chunk {
        from,
        to,
        size,
        entries: followed.entries,
        passed_over: followed.passed_over,
        done: to >= size,
    })
}

async fn thread(
    session: &AgentSession,
    archive: &Archive,
    from: Option<u64>,
    known: &Redactor,
) -> laravel::Result<Chunk> {
    let scratch = archives::Scratch::new(&format!("detail-{}", archive.id))?;
    let copy = scratch.path("t3.sqlite");
    let (database, thread_id) = t3::database_and_thread(&session.member);
    let threads = match archives::extract_member(archive, database, copy.clone()).await? {
        true => t3::read(&copy).await,
        false => Ok(Vec::new()),
    };
    drop(scratch);
    let Some((_, items)) = threads?.into_iter().find(|(thread, _)| thread.id == thread_id) else {
        return Ok(empty(from.unwrap_or(0)));
    };

    // Redacted before it is read, as a transcript line is: the entries clip long texts.
    let items: Vec<t3::Item> = items
        .into_iter()
        .map(|item| t3::Item {
            payload: serde_json::from_str(&known.text(&item.payload.to_string())).unwrap_or(Value::Null),
            ..item
        })
        .collect();
    let entries = t3::entries(&items);
    let size = entries.len() as u64;
    let from = from.unwrap_or(size.saturating_sub(T3_ENTRIES)).min(size);
    let to = (from + T3_ENTRIES).min(size);
    let entries = entries[from as usize..to as usize]
        .iter()
        .map(|entry| Entry {
            at: known.text(&entry.at),
            text: clip(&known.text(&entry.text)),
            name: known.text(&entry.name),
            r#ref: known.text(&entry.r#ref),
            ..entry.clone()
        })
        .collect();

    Ok(Chunk {
        from,
        to,
        size,
        entries,
        passed_over: 0,
        done: to >= size,
    })
}

fn empty(from: u64) -> Chunk {
    Chunk {
        from,
        to: from,
        size: from,
        entries: Vec::new(),
        passed_over: 0,
        done: true,
    }
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(ENTRY_CHARS) {
        Some((at, _)) => format!("{}\n... {} more characters", &text[..at], text[at..].chars().count()),
        None => text.to_owned(),
    }
}
