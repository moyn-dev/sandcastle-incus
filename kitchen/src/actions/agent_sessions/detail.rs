//! A session's whole transcript, read from its archive or capture a part at a time, so a page
//! shows all of it with no limit on the transcript's size: Claude Code's and Codex's files by
//! byte offset, whole records only (`sessions::follow_with`), agy's conversation by its steps,
//! T3's thread by its turn items.
//! A part is asked for by where it starts, or by a moment (`Place::At`), which is looked up by the
//! times in the transcript without reading all of it. Every part goes through the archive's `Redactor`, as the archive pages do.

use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::native::Native;
use super::{agy, codex, t3, time};
use crate::actions::archives;
use crate::actions::redact::Redactor;
use crate::actions::sessions::{self, READ_BYTES};
use crate::actions::transcript::{self, Entry};
use crate::models::{Agent, AgentSession, Archive};

/// The most entries of a T3 thread one part shows.
pub const T3_ENTRIES: u64 = 300;
/// The most steps of an agy conversation one part shows.
pub const AGY_STEPS: u64 = 300;

/// How much of a file one step of the search for a moment reads.
const PROBE_BYTES: u64 = 64 * 1024;
/// The search ends when it knows the moment this close; the part then starts before it.
const NEAR_BYTES: u64 = READ_BYTES / 4;
/// How much of what came before a moment its part shows too.
const LEAD_BYTES: u64 = 16 * 1024;
const LEAD_ENTRIES: u64 = 20;
/// How many parts are read on when records without a time or longer than a part hide the moment.
const PARTS_ON: usize = 4;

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

/// Which part of a transcript to read, in the transcript's own offsets.
#[derive(Debug, Clone, Copy)]
pub enum Place {
    /// Its last part, as a running Box's read gives its tail (`sessions::read`).
    End,
    /// The part at the start of the span.
    Start(Span),
    /// The part of the span with what happened at this time, or nearest to it.
    At(Timestamp, Span),
}

/// What is not read yet: from the end of one part to the start of a later one, so that no two
/// parts overlap.
#[derive(Debug, Clone, Copy)]
pub struct Span {
    pub from: u64,
    /// The transcript's end without it.
    pub until: Option<u64>,
}

impl Span {
    fn from(from: u64) -> Self {
        Self { from, until: None }
    }

    /// The part of `size` entries this place names, at most `most` of them. `at` gives the time
    /// of an entry.
    fn of_entries(place: Place, size: u64, most: u64, at: impl Fn(u64) -> Option<Timestamp>) -> (u64, u64) {
        let (from, until) = match place {
            Place::End => (size.saturating_sub(most), size),
            Place::Start(span) => span.within(size),
            Place::At(moment, span) => {
                let (from, until) = span.within(size);
                let nearest = (from..until)
                    .filter_map(|entry| Some((at(entry)?.duration_since(moment).abs(), entry)))
                    .min()
                    .map_or(from, |(_, entry)| entry);
                (nearest.saturating_sub(LEAD_ENTRIES).max(from), until)
            }
        };

        (from, (from + most).min(until))
    }

    fn within(self, size: u64) -> (u64, u64) {
        let until = self.until.unwrap_or(size).min(size);

        (self.from.min(until), until)
    }
}

/// The part of a session's transcript from `from` on, or without `from` its last part.
pub async fn chunk(
    session: &AgentSession,
    archive: &Archive,
    from: Option<u64>,
    known: &Redactor,
) -> laravel::Result<Chunk> {
    let place = from.map_or(Place::End, |from| Place::Start(Span::from(from)));

    part(session, archive, place, known).await
}

/// One part of a session's transcript.
pub async fn part(session: &AgentSession, archive: &Archive, place: Place, known: &Redactor) -> laravel::Result<Chunk> {
    match session.agent {
        Agent::Claude => lines(session, archive, place, known, transcript::entries).await,
        Agent::Codex => lines(session, archive, place, known, codex::entries).await,
        Agent::T3 => thread(session, archive, place, known).await,
        Agent::Agy => steps(session, archive, place, known).await,
    }
}

async fn steps(session: &AgentSession, archive: &Archive, place: Place, known: &Redactor) -> laravel::Result<Chunk> {
    let scratch = archives::Scratch::new(&format!("detail-{}", archive.id))?;
    let copy = scratch.path("agy.db");
    let steps = match archives::extract_member(archive, &session.member, copy.clone()).await? {
        true => agy::read(&copy).await,
        false => Ok(Vec::new()),
    };
    drop(scratch);
    let steps = steps?;
    let Some(native) = Native::of(Agent::Agy) else {
        return Ok(empty(0));
    };
    let size = steps.len() as u64;
    let (from, to) = Span::of_entries(place, size, AGY_STEPS, |step| {
        agy::step_entries(&steps[step as usize])
            .first()
            .and_then(|entry| time(Some(&entry.at)))
    });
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
    place: Place,
    known: &Redactor,
    parse: fn(&str) -> Vec<Entry>,
) -> laravel::Result<Chunk> {
    let member = session.member.as_str();
    match place {
        Place::Start(span) => lines_from(member, archive, span, known, parse).await,
        // The file's size first, then its last part, which may start inside a record.
        Place::End => match archives::member_range(archive, member, u64::MAX, 0).await? {
            Some((size, _)) => {
                let span = Span::from(size.saturating_sub(READ_BYTES));
                lines_from(member, archive, span, known, parse).await
            }
            None => Ok(empty(0)),
        },
        Place::At(moment, span) => {
            let mut from = record_before(archive, member, moment, span).await?;
            let mut read = lines_from(member, archive, Span { from, ..span }, known, parse).await?;
            for _ in 0..PARTS_ON {
                let reached = read
                    .entries
                    .iter()
                    .any(|entry| time(Some(&entry.at)).is_some_and(|at| at >= moment));
                if reached || read.done || read.to <= from || span.until.is_some_and(|until| read.to >= until) {
                    break;
                }
                from = read.to;
                read = lines_from(member, archive, Span { from, ..span }, known, parse).await?;
            }
            Ok(read)
        }
    }
}

async fn lines_from(
    member: &str,
    archive: &Archive,
    span: Span,
    known: &Redactor,
    parse: fn(&str) -> Vec<Entry>,
) -> laravel::Result<Chunk> {
    let from = span.from;
    let limit = span
        .until
        .map_or(READ_BYTES, |until| until.saturating_sub(from).min(READ_BYTES));
    let Some((size, read)) = archives::member_range(archive, member, from, limit).await? else {
        return Ok(empty(from));
    };
    let from = from.min(size);
    let (at_line_start, mut body) = match read.split_first() {
        Some((before, rest)) if from > 0 => (*before == b'\n', rest.to_vec()),
        _ => (true, read),
    };
    let full = body.len() as u64 >= READ_BYTES;
    body.truncate(limit as usize);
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

/// Where the part with `moment` starts: a record's start in the span, a little before the first
/// record written at `moment` or later. The records of a file are in the order they were written,
/// so it halves the span until it is close, reading [`PROBE_BYTES`] a step.
async fn record_before(archive: &Archive, member: &str, moment: Timestamp, span: Span) -> laravel::Result<u64> {
    let Some((size, _)) = archives::member_range(archive, member, u64::MAX, 0).await? else {
        return Ok(span.from);
    };
    let (mut low, mut high) = span.within(size);
    while high - low > NEAR_BYTES {
        let middle = low + (high - low) / 2;
        match first_dated(archive, member, middle, high).await? {
            Some((start, at)) if at < moment => low = start,
            _ => high = middle,
        }
    }
    let lead = low.saturating_sub(LEAD_BYTES).max(span.from.min(low));
    let Some((_, read)) = archives::member_range(archive, member, lead, low - lead).await? else {
        return Ok(low);
    };

    Ok(records(&read, lead).next().map_or(low, |(start, _)| start))
}

/// The first record that starts in `from..until` and says when it was written. One that does not
/// end in the read it starts in is passed over.
async fn first_dated(
    archive: &Archive,
    member: &str,
    mut from: u64,
    until: u64,
) -> laravel::Result<Option<(u64, Timestamp)>> {
    #[derive(Deserialize)]
    struct Dated {
        timestamp: Option<Timestamp>,
    }
    while from < until {
        let Some((_, read)) = archives::member_range(archive, member, from, PROBE_BYTES).await? else {
            return Ok(None);
        };
        let found = records(&read, from)
            .take_while(|(start, _)| *start < until)
            .find_map(|(start, line)| {
                let dated: Dated = serde_json::from_slice(line).ok()?;
                Some((start, dated.timestamp?))
            });
        if found.is_some() {
            return Ok(found);
        }
        from += PROBE_BYTES;
    }

    Ok(None)
}

/// The whole records in `read`, each with where it starts in the file. `read` is what
/// `archives::member_range` gives from the offset `from`: past 0 it starts one byte early.
fn records(read: &[u8], from: u64) -> impl Iterator<Item = (u64, &[u8])> {
    let mut start = from.saturating_sub(1);
    let mut whole = from == 0;

    read.split_inclusive(|byte| *byte == b'\n').filter_map(move |line| {
        let record = (start, line);
        let shown = whole && line.ends_with(b"\n");
        start += line.len() as u64;
        whole = true;

        shown.then_some(record)
    })
}

async fn thread(session: &AgentSession, archive: &Archive, place: Place, known: &Redactor) -> laravel::Result<Chunk> {
    let scratch = archives::Scratch::new(&format!("detail-{}", archive.id))?;
    let copy = scratch.path("t3.sqlite");
    let (database, thread_id) = t3::database_and_thread(&session.member);
    let threads = match archives::extract_member(archive, database, copy.clone()).await? {
        true => t3::read(&copy).await,
        false => Ok(Vec::new()),
    };
    drop(scratch);
    let Some((_, items)) = threads?.into_iter().find(|(thread, _)| thread.id == thread_id) else {
        return Ok(empty(0));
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
    let (from, to) = Span::of_entries(place, size, T3_ENTRIES, |entry| time(Some(&entries[entry as usize].at)));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_gives_its_whole_records_and_where_each_starts() {
        let starts = |read: &'static str, from| -> Vec<(u64, &[u8])> { records(read.as_bytes(), from).collect() };

        assert_eq!(starts("a\nbc\nd", 0), [(0, &b"a\n"[..]), (2, b"bc\n")]);
        assert_eq!(
            starts("a\nbc\n", 10),
            [(11, &b"bc\n"[..])],
            "the read starts inside a record"
        );
        assert_eq!(
            starts("\nbc\n", 10),
            [(10, &b"bc\n"[..])],
            "the byte before ends a record"
        );
    }
}
