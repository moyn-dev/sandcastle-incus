//! A session's whole transcript, read from its archive or capture a part at a time, so a page
//! shows all of it with no limit on the transcript's size: Claude Code's and Codex's files by
//! byte offset, whole records only (`sessions::follow_with`), T3's thread by its turn items.
//! Every part goes through the archive's `Redactor`, as the archive pages do.

use serde::Serialize;
use serde_json::Value;

use super::{codex, t3};
use crate::actions::archives;
use crate::actions::redact::Redactor;
use crate::actions::sessions::{self, READ_BYTES};
use crate::actions::transcript::{self, Entry};
use crate::models::{Agent, AgentSession, Archive};

/// The most entries of a T3 thread one part shows.
pub const T3_ENTRIES: u64 = 300;

/// The most characters of one entry a page shows, as for a running Box's sessions.
const ENTRY_CHARS: usize = sessions::ENTRY_CHARS;

/// One part of a transcript: its entries between `from` and `to`, and where the next part goes
/// on. For Claude Code and Codex the offsets are bytes of the file, for T3 turn items.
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

/// The part of a session's transcript from `from` on.
pub async fn chunk(session: &AgentSession, archive: &Archive, from: u64, known: &Redactor) -> laravel::Result<Chunk> {
    match session.agent {
        Agent::Claude => lines(session, archive, from, known, transcript::entries).await,
        Agent::Codex => lines(session, archive, from, known, codex::entries).await,
        Agent::T3 => thread(session, archive, from, known).await,
    }
}

async fn lines(
    session: &AgentSession,
    archive: &Archive,
    from: u64,
    known: &Redactor,
    parse: fn(&str) -> Vec<Entry>,
) -> laravel::Result<Chunk> {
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

async fn thread(session: &AgentSession, archive: &Archive, from: u64, known: &Redactor) -> laravel::Result<Chunk> {
    let scratch = std::env::temp_dir().join(format!(
        "kitchen-detail-{}-{}-{}.sqlite",
        archive.id,
        std::process::id(),
        laravel::time::Timestamp::from(laravel::now()).as_nanosecond()
    ));
    let (database, thread_id) = t3::database_and_thread(&session.member);
    let extracted = archives::extract_member(archive, database, scratch.clone()).await;
    let threads = match extracted {
        Ok(true) => t3::read(&scratch).await,
        Ok(false) => Ok(Vec::new()),
        Err(error) => Err(error),
    };
    let _ = std::fs::remove_file(&scratch);
    let Some((_, items)) = threads?.into_iter().find(|(thread, _)| thread.id == thread_id) else {
        return Ok(empty(from));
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
    let from = from.min(size);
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
