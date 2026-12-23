//! Antigravity's CLI (agy): one SQLite database per conversation,
//! `~/.gemini/antigravity-cli/conversations/<id>.db`, whose table `steps` holds the conversation in
//! order, one row a step, each a protobuf message in `step_payload`. A step is the person's input,
//! a reply of the model with its tool calls, a tool's result, or a message of the system. agy
//! publishes no schema: the fields below were read from real conversations (#468), and
//! `tests/fixtures/sessions/agy.sql` keeps one, pruned to these fields.
//!
//! The archive holds a copy made with SQLite's backup (`box_tar::PACK`), read here with the SQLite
//! the Kitchen links. A running Box's conversation is read on the Box by [`DUMP`], which prints
//! each row as one JSON [`line`](Step::of_line), so a transcript of agy follows by row as one of
//! Claude Code follows by byte. Nothing here touches a file but [`read`].

use std::path::Path;

use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteRow};
use laravel::db::sqlx::{self, Connection, Row, TypeInfo, ValueRef};
use laravel::time::Timestamp;
use serde_json::Value;

use super::tools::chars;
use super::{Event, Parsed, Signals, What, first_line, tool_input};
use crate::actions::transcript::{Entry, EntryKind};
use crate::models::Agent;

/// The fields of a step, as agy writes them.
mod field {
    /// The step's metadata: when it was made, its model call's usage and model, and a result's call.
    pub const METADATA: u64 = 5;
    pub const CREATED: u64 = 1;
    pub const SECONDS: u64 = 1;
    pub const NANOS: u64 = 2;
    /// A tool result's step names the call it answers.
    pub const CALL: u64 = 4;
    /// Tokens of the model call: 2 uncached input, 3 output, 5 cached input.
    pub const USAGE: u64 = 9;
    pub const UNCACHED: u64 = 2;
    pub const OUTPUT: u64 = 3;
    pub const CACHED: u64 = 5;
    /// The model's settings; 8 is its name, `gemini-api://<model>`.
    pub const MODEL_SETTINGS: u64 = 24;
    pub const MODEL: u64 = 8;
    /// What the person sent; 2 is its text.
    pub const INPUT: u64 = 19;
    pub const INPUT_TEXT: u64 = 2;
    /// A reply of the model: 1 its text, 7 a tool call.
    pub const RESPONSE: u64 = 20;
    pub const RESPONSE_TEXT: u64 = 1;
    pub const RESPONSE_CALL: u64 = 7;
    /// A tool call: 1 its id, 2 the tool, 3 its arguments as JSON.
    pub const CALL_ID: u64 = 1;
    pub const CALL_TOOL: u64 = 2;
    pub const CALL_ARGUMENTS: u64 = 3;
    /// Why a step failed, in `error_details` and in the step: 3 for a person, 2 for a log.
    pub const ERROR: u64 = 31;
    pub const ERROR_SHOWN: u64 = 3;
    pub const ERROR_LOGGED: u64 = 2;
    /// A message of the system, such as a hook's, which no page shows.
    pub const SYSTEM: u64 = 114;
    /// A tool's own step sits in a field of 100 or more, by tool; its 2 is the result, whose 1 is
    /// the text the model read.
    pub const FIRST_TOOL: u64 = 100;
    pub const TOOL_RESULT: u64 = 2;
    pub const TOOL_TEXT: u64 = 1;
}

/// A step's `status` once it failed.
const FAILED: i64 = 7;

/// Prints the rows of one conversation as [`Step`] lines, from the row `$3` on, or the rows of its
/// end that fit when `$3` is below 0, at most `$4` bytes. Its first line is the conversation's
/// row count and the first row it prints, or `none` when there is no such conversation. A row
/// longer than `$4` alone is printed as `{"idx": n, "passed_over": true}`. Read-only, with the
/// Box's `python3`. Run as `python3 -I -c "$DUMP" <dir> <id> <from> <limit>`.
pub const DUMP: &str = r#"
import json, os, sqlite3, sys
root, sid, start, limit = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
path = os.path.join(os.environ["HOME"], root, sid + ".db")
if not os.path.isfile(path):
    print("none")
    sys.exit(0)
conn = sqlite3.connect("file:" + path + "?mode=ro", uri=True)
sizes = conn.execute("SELECT idx, coalesce(length(step_payload), 0) + coalesce(length(error_details), 0) FROM steps ORDER BY idx").fetchall()
count = sizes[-1][0] + 1 if sizes else 0
if start < 0:
    start, total = count, 0
    for idx, size in reversed(sizes):
        total += 2 * size + 64
        if total > limit and start < count:
            break
        start = idx
start = min(start, count)
print(count, start)
used = 0
rows = conn.execute("SELECT idx, status, step_payload, error_details FROM steps WHERE idx >= ? ORDER BY idx", (start,))
for idx, status, payload, error in rows:
    blob = lambda value: value.hex() if isinstance(value, bytes) else ""
    line = json.dumps({"idx": idx, "status": status, "payload": blob(payload), "error": blob(error)})
    if len(line) + 1 > limit:
        if used == 0:
            print(json.dumps({"idx": idx, "passed_over": True}))
        break
    if used + len(line) + 1 > limit:
        break
    print(line)
    used += len(line) + 1
"#;

/// One row of `steps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub idx: u64,
    pub status: i64,
    pub payload: Vec<u8>,
    pub error: Vec<u8>,
}

/// What one line of [`DUMP`] says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Step(Step),
    /// A row too long for one read.
    PassedOver(u64),
}

impl Step {
    /// The line [`DUMP`] prints for this step.
    pub fn line(&self) -> String {
        let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();

        serde_json::json!({
            "idx": self.idx,
            "status": self.status,
            "payload": hex(&self.payload),
            "error": hex(&self.error),
        })
        .to_string()
    }

    /// The step a line of [`DUMP`] prints, or a row it passed over. `None` for anything else.
    pub fn of_line(line: &str) -> Option<Line> {
        let Value::Object(row) = serde_json::from_str::<Value>(line).ok()? else {
            return None;
        };
        let idx = row.get("idx")?.as_u64()?;
        if row.get("passed_over").and_then(Value::as_bool) == Some(true) {
            return Some(Line::PassedOver(idx));
        }
        let blob = |name: &str| unhex(row.get(name).and_then(Value::as_str).unwrap_or_default());

        Some(Line::Step(Self {
            idx,
            status: row.get("status").and_then(Value::as_i64).unwrap_or_default(),
            payload: blob("payload")?,
            error: blob("error")?,
        }))
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect()
}

/// The conversation's steps, from a copy of its database.
pub async fn read(path: &Path) -> laravel::Result<Vec<Step>> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let rows = sqlx::query("SELECT idx, status, step_payload, error_details FROM steps ORDER BY idx")
        .fetch_all(&mut connection)
        .await;
    connection.close().await?;

    // The Box wrote the database: a value of another type than agy's is none.
    Ok(rows?
        .iter()
        .filter_map(|row| {
            Some(Step {
                idx: u64::try_from(integer(row, 0)?).ok()?,
                status: integer(row, 1).unwrap_or_default(),
                payload: blob(row, 2),
                error: blob(row, 3),
            })
        })
        .collect())
}

fn integer(row: &SqliteRow, column: usize) -> Option<i64> {
    let raw = row.try_get_raw(column).ok()?;
    (!raw.is_null() && raw.type_info().name() == "INTEGER")
        .then(|| row.try_get::<i64, _>(column).ok())
        .flatten()
}

fn blob(row: &SqliteRow, column: usize) -> Vec<u8> {
    let Ok(raw) = row.try_get_raw(column) else {
        return Vec::new();
    };
    if raw.is_null() || raw.type_info().name() != "BLOB" {
        return Vec::new();
    }
    row.try_get::<Vec<u8>, _>(column).unwrap_or_default()
}

/// A protobuf message, read as far as it is whole. agy's messages are not trusted to be: a field
/// that does not parse ends the message there.
struct Message<'a>(&'a [u8]);

enum Value_<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

impl<'a> Message<'a> {
    fn fields(&self) -> impl Iterator<Item = (u64, Value_<'a>)> + 'a {
        let mut rest = self.0;
        std::iter::from_fn(move || {
            let (key, after) = varint(rest)?;
            let (value, after) = match key & 7 {
                0 => {
                    let (number, after) = varint(after)?;
                    (Value_::Number(number), after)
                }
                1 => (Value_::Bytes(after.get(..8)?), after.get(8..)?),
                2 => {
                    let (length, after) = varint(after)?;
                    let length = usize::try_from(length).ok()?;
                    (Value_::Bytes(after.get(..length)?), after.get(length..)?)
                }
                5 => (Value_::Bytes(after.get(..4)?), after.get(4..)?),
                _ => return None,
            };
            rest = after;
            Some((key >> 3, value))
        })
    }

    fn message(&self, field: u64) -> Option<Message<'a>> {
        self.fields().find_map(|(number, value)| match value {
            Value_::Bytes(bytes) if number == field => Some(Message(bytes)),
            _ => None,
        })
    }

    fn messages(&self, field: u64) -> impl Iterator<Item = Message<'a>> + 'a {
        self.fields().filter_map(move |(number, value)| match value {
            Value_::Bytes(bytes) if number == field => Some(Message(bytes)),
            _ => None,
        })
    }

    fn text(&self, field: u64) -> Option<String> {
        let message = self.message(field)?;
        std::str::from_utf8(message.0).ok().map(str::to_owned)
    }

    fn number(&self, field: u64) -> Option<u64> {
        self.fields().find_map(|(number, value)| match value {
            Value_::Number(found) if number == field => Some(found),
            _ => None,
        })
    }

    fn path(&self, fields: &[u64]) -> Option<Message<'a>> {
        fields
            .iter()
            .try_fold(Message(self.0), |message, field| message.message(*field))
    }
}

fn varint(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let mut value = 0u64;
    for (at, byte) in bytes.iter().enumerate().take(10) {
        value |= u64::from(byte & 0x7F) << (7 * at);
        if byte & 0x80 == 0 {
            return Some((value, &bytes[at + 1..]));
        }
    }
    None
}

/// A tool call of a reply, or the call a result answers.
struct Call {
    id: String,
    tool: String,
    arguments: String,
}

impl Call {
    fn of(message: &Message) -> Option<Self> {
        Some(Self {
            id: message.text(field::CALL_ID).unwrap_or_default(),
            tool: message.text(field::CALL_TOOL)?,
            arguments: message.text(field::CALL_ARGUMENTS).unwrap_or_default(),
        })
    }

    fn whole(&self) -> Value {
        serde_json::from_str(&self.arguments).unwrap_or_else(|_| Value::String(self.arguments.clone()))
    }

    /// Its input as one line, as the other agents' are shown. agy names its arguments in
    /// CamelCase (`CommandLine`, `Path`); the first of these it has is the line.
    fn input(&self) -> String {
        const SUMMARY: [&str; 6] = ["CommandLine", "Path", "AbsolutePath", "Url", "Query", "Pattern"];
        match serde_json::from_str::<Value>(&self.arguments) {
            Ok(parsed @ Value::Object(_)) => SUMMARY
                .iter()
                .find_map(|name| {
                    parsed
                        .get(*name)
                        .and_then(Value::as_str)
                        .filter(|text| !text.trim().is_empty())
                })
                .map_or_else(|| tool_input(Some(&parsed)), str::to_owned),
            _ => self.arguments.clone(),
        }
    }
}

/// What a step is, read from its fields.
enum Said {
    Prompt(String),
    Reply { text: String, calls: Vec<Call> },
    Result { call: Call, text: String, error: bool },
    Failed(String),
    Nothing,
}

struct Read {
    at: Option<Timestamp>,
    model: Option<String>,
    usage: Option<(i64, i64)>,
    said: Said,
}

fn read_step(step: &Step) -> Read {
    let payload = Message(&step.payload);
    let metadata = payload.message(field::METADATA);
    let at = metadata
        .as_ref()
        .and_then(|metadata| metadata.message(field::CREATED))
        .and_then(|created| {
            let seconds = i64::try_from(created.number(field::SECONDS)?).ok()?;
            let nanos = i32::try_from(created.number(field::NANOS).unwrap_or_default()).ok()?;
            Timestamp::new(seconds, nanos).ok()
        });
    let model = metadata
        .as_ref()
        .and_then(|metadata| metadata.path(&[field::MODEL_SETTINGS]))
        .and_then(|settings| settings.text(field::MODEL))
        .map(|model| model.strip_prefix("gemini-api://").unwrap_or(&model).to_owned())
        .filter(|model| !model.is_empty());
    let usage = metadata
        .as_ref()
        .and_then(|metadata| metadata.message(field::USAGE))
        .map(|usage| {
            let count = |field| i64::try_from(usage.number(field).unwrap_or_default()).unwrap_or(i64::MAX);
            (
                count(field::UNCACHED).saturating_add(count(field::CACHED)),
                count(field::OUTPUT),
            )
        });
    let call = metadata
        .as_ref()
        .and_then(|metadata| metadata.message(field::CALL))
        .and_then(|call| Call::of(&call));
    let error =
        error_text(&Message(&step.error)).or_else(|| payload.message(field::ERROR).and_then(|e| error_text(&e)));
    let failed = step.status == FAILED || error.is_some();

    let said = if let Some(input) = payload.message(field::INPUT) {
        Said::Prompt(input.text(field::INPUT_TEXT).unwrap_or_default())
    } else if let Some(response) = payload.message(field::RESPONSE) {
        Said::Reply {
            text: response.text(field::RESPONSE_TEXT).unwrap_or_default(),
            calls: response
                .messages(field::RESPONSE_CALL)
                .filter_map(|call| Call::of(&call))
                .collect(),
        }
    } else if let Some(call) = call {
        let text = payload
            .fields()
            .find_map(|(number, value)| match value {
                Value_::Bytes(bytes) if number >= field::FIRST_TOOL && number != field::SYSTEM => Message(bytes)
                    .path(&[field::TOOL_RESULT])
                    .and_then(|result| result.text(field::TOOL_TEXT)),
                _ => None,
            })
            .unwrap_or_default();
        let exited = command_failed(&text);
        Said::Result {
            call,
            text: if text.is_empty() {
                error.clone().unwrap_or_default()
            } else {
                text
            },
            error: failed || exited,
        }
    } else if failed && payload.message(field::SYSTEM).is_none() {
        Said::Failed(error.unwrap_or_default())
    } else {
        Said::Nothing
    };

    Read { at, model, usage, said }
}

fn error_text(error: &Message) -> Option<String> {
    error
        .text(field::ERROR_SHOWN)
        .or_else(|| error.text(field::ERROR_LOGGED))
        .filter(|text| !text.trim().is_empty())
}

/// Whether a command's result says it exited with another code than 0: agy marks such a step done.
fn command_failed(text: &str) -> bool {
    text.strip_prefix("Command exited with code ")
        .and_then(|rest| rest.split('.').next())
        .and_then(|code| code.trim().parse::<i64>().ok())
        .is_some_and(|code| code != 0)
}

/// What a page shows of one step: a prompt, a reply and its tool calls, or a tool's result. The
/// texts are not clipped here, so a redaction after it sees every value whole; the reader clips.
pub fn step_entries(step: &Step) -> Vec<Entry> {
    let read = read_step(step);
    let at = read.at.map(|at| at.to_string()).unwrap_or_default();
    let entry = |kind, text: String| Entry {
        kind,
        at: at.clone(),
        text,
        name: String::new(),
        r#ref: String::new(),
        error: false,
    };
    let entries = match read.said {
        Said::Prompt(text) => vec![entry(EntryKind::Prompt, text)],
        Said::Reply { text, calls } => std::iter::once(entry(EntryKind::Reply, text))
            .chain(calls.into_iter().map(|call| Entry {
                name: call.tool.clone(),
                r#ref: call.id.clone(),
                ..entry(EntryKind::Tool, call.input())
            }))
            .collect(),
        Said::Result { call, text, error } => vec![Entry {
            name: call.tool,
            r#ref: call.id,
            error,
            ..entry(EntryKind::Result, text)
        }],
        Said::Failed(text) => vec![Entry {
            error: true,
            ..entry(EntryKind::Result, text)
        }],
        Said::Nothing => Vec::new(),
    };

    entries
        .into_iter()
        .filter(|entry| !entry.text.trim().is_empty() || entry.kind == EntryKind::Tool)
        .collect()
}

/// The steps of one conversation as the index keeps them. `path` is the database's path in the
/// archive; the conversation's id is its file name.
pub fn parse(path: &str, steps: &[Step]) -> Option<Parsed> {
    let key = path.rsplit('/').next()?.strip_suffix(".db")?.to_owned();
    let mut parsed = Parsed {
        agent: Agent::Agy,
        key,
        parent_key: None,
        member: path.to_owned(),
        title: None,
        events: Vec::new(),
        native_key: None,
        ran_on: Vec::new(),
        directory: None,
        // A step carries the time it was made and no end, and no step says that a turn ended or
        // was cut off.
        signals: Signals::default(),
    };
    let mut model = None;
    for step in steps {
        let read = read_step(step);
        if let Some(named) = read.model
            && model.as_ref() != Some(&named)
        {
            parsed.events.push(Event::new(read.at, What::Model(named.clone())));
            model = Some(named);
        }
        if let Some((input, output)) = read.usage {
            parsed.events.push(Event::new(read.at, What::Usage { input, output }));
        }
        match read.said {
            Said::Prompt(text) => {
                if parsed.title.is_none() {
                    parsed.title = first_line(&text);
                }
                parsed.events.push(Event::new(read.at, What::Prompt(text)));
            }
            Said::Reply { text, calls } => {
                if !text.trim().is_empty() {
                    parsed
                        .events
                        .push(Event::new(read.at, What::Said { chars: chars(&text) }));
                }
                for call in calls {
                    parsed.events.push(Event::new(
                        read.at,
                        What::tool(&call.id, &call.tool, call.input(), &call.whole()),
                    ));
                }
            }
            Said::Result { call, text, error } => {
                parsed
                    .events
                    .push(Event::new(read.at, What::result(&call.id, error, None, &text)));
            }
            Said::Failed(_) => parsed.events.push(Event::new(read.at, What::Error)),
            Said::Nothing => {}
        }
    }

    (!parsed.events.is_empty()).then_some(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixture's rows, read from its SQL by the same `python3` a Box has.
    fn steps() -> Vec<Step> {
        let sql = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sessions/agy.sql");
        let output = std::process::Command::new("python3")
            .args([
                "-I",
                "-c",
                "import json, sqlite3, sys\n\
                 c = sqlite3.connect(':memory:'); c.executescript(open(sys.argv[1]).read())\n\
                 for i, s, p, e in c.execute('SELECT idx, status, step_payload, error_details FROM steps ORDER BY idx'):\n\
                 \x20   print(json.dumps({'idx': i, 'status': s, 'payload': (p or b'').hex(), 'error': (e or b'').hex()}))",
                sql,
            ])
            .output()
            .expect("python3");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| match Step::of_line(line) {
                Some(Line::Step(step)) => step,
                other => panic!("not a step: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_conversation_shows_its_prompt_tool_calls_results_and_reply() {
        let entries: Vec<Entry> = steps().iter().flat_map(step_entries).collect();
        let kinds: Vec<(EntryKind, &str, bool)> = entries
            .iter()
            .map(|entry| (entry.kind, entry.name.as_str(), entry.error))
            .collect();

        assert_eq!(
            kinds,
            [
                (EntryKind::Prompt, "", false),
                (EntryKind::Tool, "run_command", false),
                (EntryKind::Result, "run_command", false),
                (EntryKind::Tool, "run_command", false),
                (EntryKind::Result, "run_command", true),
                (EntryKind::Tool, "read_file", false),
                (EntryKind::Result, "read_file", true),
                (EntryKind::Tool, "write_file", false),
                (EntryKind::Result, "write_file", false),
                (EntryKind::Reply, "", false),
            ]
        );
        assert!(entries[0].text.starts_with("Do these steps in order"));
        assert_eq!(entries[1].text, "cat note.txt");
        assert_eq!(entries[1].r#ref, entries[2].r#ref);
        assert!(entries[2].text.contains("hello"));
        assert_eq!(entries[6].text, "file does not exist");
        assert!(entries[9].text.contains("contains `hello`"));
        assert!(entries[0].at.starts_with("2026-12-19T"), "{}", entries[0].at);
    }

    #[test]
    fn a_conversation_gives_the_index_its_prompt_tools_errors_and_tokens() {
        let parsed = parse(
            ".gemini/antigravity-cli/conversations/6b83cb4a-0605-4735-9a6c-0a813c4ea44f.db",
            &steps(),
        )
        .expect("a session");
        let metrics = super::super::metrics::of(&parsed.events);

        assert_eq!(parsed.agent, Agent::Agy);
        assert_eq!(parsed.key, "6b83cb4a-0605-4735-9a6c-0a813c4ea44f");
        assert!(parsed.title.as_deref().unwrap().starts_with("Do these steps in order"));
        assert_eq!(metrics.prompts, 1);
        assert_eq!(metrics.tool_calls, 4);
        assert_eq!(metrics.tool_errors, 2);
        assert!(metrics.input_tokens > 0 && metrics.output_tokens > 0);
        assert_eq!(metrics.models, ["gemini-4-neon-xhigh"]);
    }

    #[test]
    fn a_line_that_is_no_step_is_none_and_a_long_row_is_passed_over() {
        assert_eq!(Step::of_line("none"), None);
        assert_eq!(Step::of_line(r#"{"idx": 4, "payload": "zz"}"#), None);
        assert_eq!(
            Step::of_line(r#"{"idx": 4, "passed_over": true}"#),
            Some(Line::PassedOver(4))
        );
    }

    #[test]
    fn a_broken_blob_reads_as_far_as_it_is_whole() {
        let step = Step {
            idx: 0,
            status: 3,
            payload: vec![0x9A, 0x01, 0xFF],
            error: Vec::new(),
        };

        assert!(step_entries(&step).is_empty());
    }
}
