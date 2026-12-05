//! The Claude Code sessions of a running Box, read live with `sc connect`. Reading a transcript
//! goes on from an offset, so a page follows a session while the agent writes it. What a reader
//! sees goes through [`redact`](crate::actions::redact).
//!
//! The Box is not trusted to be small: the listing is capped, a read takes at most
//! [`READ_BYTES`], and a record longer than that is passed over.

use std::str::FromStr;

use laravel::prelude::*;
use laravel::stream::StreamExt;
use serde::Serialize;

use crate::actions::launch::BoxName;
use crate::actions::redact::{self, redact};
use crate::actions::sc;
use crate::actions::transcript::{self, Entry, Session};

/// The most sessions a Box lists, newest first. Subagents count.
pub const SESSIONS: usize = 200;
/// The most bytes of a transcript one read takes. A record longer than this is passed over.
pub const READ_BYTES: u64 = 512 * 1024;
/// The most characters of one entry a page shows. The parser clips tool calls and results; a
/// prompt, reply or thinking is clipped here, after redaction.
pub const ENTRY_CHARS: usize = 20_000;
/// The most bytes of a listing the Kitchen reads.
const LISTING_BYTES: usize = 256 * 1024;

/// What the read command prints, and nothing else, when the Box has no session of that id. It is
/// said on stdout: `sc connect` exits 1 for every failure of the remote command, whatever its
/// code was, so an exit code cannot tell "no such session" from a Box that did not answer.
const NO_SUCH_SESSION: &str = "none";

/// A session's id as its file names it: `<id>.jsonl`. It is put into a command line on the Box
/// and into the page's URL, so only these characters pass, and only an id that shows nothing
/// redaction would hide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct SessionId(String);

#[derive(Debug, thiserror::Error)]
#[error("not a session id")]
pub struct NotASessionId;

impl FromStr for SessionId {
    type Err = NotASessionId;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        let shaped = (1..=100).contains(&id.len())
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if shaped && redact(id) == id {
            Ok(Self(id.to_owned()))
        } else {
            Err(NotASessionId)
        }
    }
}

impl SessionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The Box did not answer, or answered something the Kitchen does not read.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct BoxSilent(String);

#[derive(Debug, thiserror::Error)]
pub enum ReadFailed {
    #[error("the Box has no such session")]
    NoSuchSession,
    #[error(transparent)]
    BoxSilent(#[from] BoxSilent),
}

/// A session as the list shows it. Its path is redacted: a project directory is named for the
/// directory the agent worked in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listed {
    pub id: SessionId,
    pub path: String,
    pub bytes: u64,
    /// Seconds since the epoch.
    pub modified: u64,
    pub parent: Option<String>,
    /// A subagent of the session above it.
    pub subagent: bool,
}

/// The sessions on the Box, newest first, each followed by its subagents. A Box without
/// `~/.claude/projects` has none.
pub async fn list(name: &BoxName) -> Result<Vec<Listed>, BoxSilent> {
    let command = format!(
        r#"d="$HOME/.claude/projects"; [ -d "$d" ] || exit 0
find "$d" -type f -name '*.jsonl' -printf '%s %Ts %P\n' 2>/dev/null | sort -k2,2nr | head -n {SESSIONS}"#
    );
    let (code, output) = on_box(name, &command, LISTING_BYTES).await?;
    if code != Some(0) {
        return Err(BoxSilent("The Box did not list its sessions.".to_owned()));
    }

    Ok(listing(&String::from_utf8_lossy(&output)))
}

/// The sessions in what `find -printf '%s %Ts %P\n'` printed. A file whose name is no session id
/// is left out.
pub fn listing(printed: &str) -> Vec<Listed> {
    let sessions = printed
        .lines()
        .filter_map(|line| {
            let (bytes, rest) = line.split_once(' ')?;
            let (modified, path) = rest.split_once(' ')?;
            Session::at(path, bytes.parse().ok()?, modified.parse().ok()?)
        })
        .filter(|session| session.id.parse::<SessionId>().is_ok())
        .take(SESSIONS)
        .collect();

    transcript::tree(sessions)
        .into_iter()
        .filter_map(|(session, subagent)| {
            Some(Listed {
                id: session.id.parse().ok()?,
                path: redact(&session.path),
                bytes: session.bytes,
                modified: session.modified,
                parent: session.parent.map(|parent| redact(&parent)),
                subagent,
            })
        })
        .collect()
}

/// What one read of a transcript found: the entries of the whole records between `from` and
/// `to`, redacted. The next read goes on from `to`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Followed {
    pub from: u64,
    pub to: u64,
    /// The transcript's size when it was read.
    pub size: u64,
    pub entries: Vec<Entry>,
    /// Records longer than [`READ_BYTES`] that were passed over.
    pub passed_over: u32,
}

/// Reads the session `id` on the Box from the offset `from`, or, without one, its last
/// [`READ_BYTES`].
pub async fn read(name: &BoxName, id: &SessionId, from: Option<u64>) -> Result<Followed, ReadFailed> {
    let from = from.map_or_else(|| "-1".to_owned(), |from| from.to_string());
    let limit = READ_BYTES;
    // From an offset past 0 the read starts one byte early: whether that byte ends a line says
    // whether the read starts on a record or inside one.
    let command = format!(
        r#"f=$(find "$HOME/.claude/projects" -type f -name '{id}.jsonl' -print -quit 2>/dev/null); [ -n "$f" ] || {{ echo {NO_SUCH_SESSION}; exit 0; }}
s=$(stat -c %s -- "$f") || exit 4; from={from}
[ "$from" -ge 0 ] || from=$(( s > {limit} ? s - {limit} : 0 ))
[ "$from" -le "$s" ] || from=$s
printf '%s %s\n' "$s" "$from"
if [ "$from" -gt 0 ]; then tail -c +"$from" -- "$f" | head -c {early}; else head -c {limit} -- "$f"; fi"#,
        id = id.as_str(),
        early = limit + 1,
    );
    let (code, output) = on_box(name, &command, (limit + 64) as usize).await?;
    if code != Some(0) {
        return Err(BoxSilent("The Box did not answer.".to_owned()).into());
    }

    let unreadable = || BoxSilent("The Box answered something the Kitchen does not read.".to_owned());
    let newline = output.iter().position(|byte| *byte == b'\n').ok_or_else(unreadable)?;
    let head = std::str::from_utf8(&output[..newline]).map_err(|_| unreadable())?;
    if head == NO_SUCH_SESSION {
        return Err(ReadFailed::NoSuchSession);
    }
    let (size, from) = head.split_once(' ').ok_or_else(unreadable)?;
    let (size, from): (u64, u64) = (
        size.parse().map_err(|_| unreadable())?,
        from.parse().map_err(|_| unreadable())?,
    );
    let mut body = &output[newline + 1..];
    let at_line_start = if from == 0 {
        true
    } else {
        let (before, rest) = body.split_first().ok_or_else(unreadable)?;
        body = rest;
        *before == b'\n'
    };
    let full = body.len() as u64 >= limit;
    let body = &body[..body.len().min(limit as usize)];

    Ok(Followed {
        size,
        ..follow(body, from, at_line_start, full)
    })
}

/// The redacted entries of the whole records in `bytes`, read from the offset `from`, and the
/// offset to go on from. `at_line_start` says whether `bytes` starts on a record; if not, the
/// part up to the first line end is no whole record and shows nothing. `full` says the read took
/// all it may: then a record that does not end in `bytes` is too long and is passed over, where
/// otherwise it waits for the agent to finish writing it. It touches no file and no Box, so an
/// Archive may follow a transcript with it as well.
pub fn follow(bytes: &[u8], from: u64, at_line_start: bool, full: bool) -> Followed {
    let mut followed = Followed {
        from,
        to: from,
        size: from + bytes.len() as u64,
        entries: Vec::new(),
        passed_over: 0,
    };

    let start = if at_line_start {
        0
    } else {
        match bytes.iter().position(|byte| *byte == b'\n') {
            Some(newline) => newline + 1,
            None => {
                if full {
                    followed.to = from + bytes.len() as u64;
                }
                return followed;
            }
        }
    };
    let rest = &bytes[start..];
    let end = rest
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |newline| newline + 1);

    followed.entries = String::from_utf8_lossy(&rest[..end])
        .lines()
        .flat_map(redact::entries)
        .map(|entry| Entry {
            text: clip(entry.text),
            ..entry
        })
        .collect();
    followed.to = from + (start + end) as u64;
    // Only a record that had the whole read to itself is too long. One that starts after the end
    // of another gets its own read next.
    if end == 0 && start == 0 && full && !rest.is_empty() {
        followed.passed_over = 1;
        followed.to = from + bytes.len() as u64;
    }

    followed
}

fn clip(text: String) -> String {
    match text.char_indices().nth(ENTRY_CHARS) {
        Some((at, _)) => format!("{}\n... {} more characters", &text[..at], text[at..].chars().count()),
        None => text,
    }
}

/// Runs `command` on the Box and keeps at most `limit` bytes of what it prints; a Box that
/// prints more is cut off. Its exit code is `None` when it was cut off or killed.
async fn on_box(name: &BoxName, command: &str, limit: usize) -> Result<(Option<i32>, Vec<u8>), BoxSilent> {
    let silent = |_| BoxSilent("The Kitchen could not run `sc`.".to_owned());
    let process = sc::connect(name, command).map_err(|error| BoxSilent(error.to_string()))?;
    let mut running = process.timeout(20.seconds()).quietly().start().map_err(silent)?;

    let mut output = Vec::new();
    {
        let mut chunks = running.chunks();
        while let Some(chunk) = chunks.next().await {
            if chunk.kind() != laravel::process::OutputKind::Stdout {
                continue;
            }
            output.extend_from_slice(chunk.bytes());
            if output.len() > limit {
                return Ok((None, output));
            }
        }
    }
    let result = running
        .wait()
        .await
        .map_err(|_| BoxSilent("The Box did not answer in time.".to_owned()))?;

    Ok((result.exit_code(), output))
}
