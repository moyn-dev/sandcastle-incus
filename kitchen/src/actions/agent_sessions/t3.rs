//! T3's sessions: one per thread of `~/.t3/userdata/statev2.sqlite`, whose turn items in order
//! are the person's prompts, the replies, the reasoning and the tool calls. The archive holds a
//! copy of the database made with SQLite's backup (`box_tar::PACK`); it is read here with the
//! SQLite the Kitchen links. `src/actions/activity.py` reads the same tables on a Box.

use std::path::Path;

use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use laravel::db::sqlx::{self, AssertSqlSafe, Connection, Row};
use serde_json::Value;

use super::{Event, Parsed, TITLE_CHARS, What, first_line, time, tool_input};
use crate::actions::transcript::{Entry, EntryKind};
use crate::models::Agent;

/// Where T3's database is in an archive.
pub const DATABASE: &str = ".t3/userdata/statev2.sqlite";

/// Turn item types that are no tool call. `subagent` is one: the agent calls its Agent tool, and
/// the subagent's own work is its own thread.
const NOT_TOOLS: [&str; 9] = [
    "assistant_message",
    "user_message",
    "reasoning",
    "checkpoint",
    "notification",
    "user_input_request",
    "error",
    "run_interrupt_request",
    "link_request",
];

const RESULT_CHARS: usize = 4000;
const INPUT_CHARS: usize = 400;

#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub model: Option<String>,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub updated_at: String,
    pub payload: Value,
}

impl Item {
    fn text(&self, name: &str) -> &str {
        self.payload.get(name).and_then(Value::as_str).unwrap_or_default()
    }

    fn at(&self) -> &str {
        match self.text("startedAt") {
            "" => &self.updated_at,
            started => started,
        }
    }

    fn is_tool(&self) -> bool {
        !NOT_TOOLS.contains(&self.kind.as_str())
    }

    fn is_prompt(&self) -> bool {
        self.kind == "user_message" && self.text("createdBy") != "agent"
    }

    fn tool_name(&self) -> String {
        match (self.kind.as_str(), self.text("toolName")) {
            ("dynamic_tool", name) if !name.is_empty() => name.to_owned(),
            (kind, _) => kind.to_owned(),
        }
    }

    fn tool_input(&self) -> String {
        match self.kind.as_str() {
            "command_execution" => self.text("input").to_owned(),
            "file_change" => self.text("fileName").to_owned(),
            "subagent" => self.text("prompt").to_owned(),
            _ => tool_input(self.payload.get("input")),
        }
    }

    fn ended(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "failed" | "interrupted" | "cancelled"
        )
    }
}

/// A thread's turn items as the index keeps them.
pub fn parse(thread: &Thread, items: &[Item]) -> Option<Parsed> {
    let mut events = Vec::new();
    if let Some(model) = &thread.model {
        events.push(Event::new(
            items.first().and_then(|item| time(Some(item.at()))),
            What::Model(model.clone()),
        ));
    }
    for item in items {
        let at = time(Some(item.at()));
        match item.kind.as_str() {
            "user_message" if item.is_prompt() => {
                events.push(Event::new(at, What::Prompt(item.text("text").to_owned())))
            }
            "assistant_message" | "reasoning" => events.push(Event::new(at, What::Said)),
            "error" => events.push(Event::new(at, What::Error)),
            _ if item.is_tool() => {
                events.push(Event::new(
                    at,
                    What::Tool {
                        id: item.id.clone(),
                        name: item.tool_name(),
                        input: item.tool_input(),
                    },
                ));
                if item.ended() {
                    events.push(Event::new(
                        time(Some(&item.updated_at)).or(at),
                        What::Result {
                            id: item.id.clone(),
                            error: item.status == "failed",
                        },
                    ));
                }
            }
            _ => {}
        }
    }
    if items.is_empty() {
        return None;
    }
    let first_prompt = events.iter().find_map(|event| match &event.what {
        What::Prompt(text) => Some(text.as_str()),
        _ => None,
    });
    let title =
        first_line(&thread.title, TITLE_CHARS).or_else(|| first_prompt.and_then(|text| first_line(text, TITLE_CHARS)));

    Some(Parsed {
        agent: Agent::T3,
        key: thread.id.clone(),
        parent_key: thread.parent.clone(),
        member: thread.id.clone(),
        title,
        events,
    })
}

/// What a thread's turn items show on a page, unredacted.
pub fn entries(items: &[Item]) -> Vec<Entry> {
    let mut shown = Vec::new();
    for item in items {
        let entry = |kind, text: String| Entry {
            kind,
            at: item.at().to_owned(),
            text,
            name: String::new(),
            r#ref: String::new(),
            error: false,
        };
        match item.kind.as_str() {
            "user_message" => shown.push(entry(EntryKind::Prompt, item.text("text").to_owned())),
            "assistant_message" => shown.push(entry(EntryKind::Reply, item.text("text").to_owned())),
            "reasoning" => shown.push(entry(EntryKind::Thinking, item.text("text").to_owned())),
            "error" => shown.push(Entry {
                error: true,
                ..entry(
                    EntryKind::Result,
                    text_of(item.payload.get("message")).unwrap_or_else(|| "error".to_owned()),
                )
            }),
            _ if item.is_tool() => {
                shown.push(Entry {
                    name: item.tool_name(),
                    r#ref: item.id.clone(),
                    ..entry(EntryKind::Tool, clip(&item.tool_input(), INPUT_CHARS))
                });
                let output = text_of(item.payload.get("output"))
                    .or_else(|| text_of(item.payload.get("result")))
                    .or_else(|| text_of(item.payload.get("diffStr")));
                if item.ended() || output.is_some() {
                    shown.push(Entry {
                        r#ref: item.id.clone(),
                        error: item.status == "failed",
                        at: item.updated_at.clone(),
                        ..entry(
                            EntryKind::Result,
                            clip(&output.unwrap_or_else(|| item.status.clone()), RESULT_CHARS),
                        )
                    });
                }
            }
            _ => {}
        }
    }
    shown.retain(|entry| !entry.text.trim().is_empty());

    shown
}

fn text_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

fn clip(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_owned();
    }
    let kept: String = text.chars().take(limit).collect();

    format!("{kept}\n... {} more characters", count - limit)
}

/// Every thread of a copy of T3's database with its turn items in order. A database of an older
/// T3, whose tables lack a column, is read without it.
pub async fn read(path: &Path) -> laravel::Result<Vec<(Thread, Vec<Item>)>> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let read = read_from(&mut connection).await;
    connection.close().await?;

    read
}

async fn read_from(connection: &mut SqliteConnection) -> laravel::Result<Vec<(Thread, Vec<Item>)>> {
    let tables: Vec<String> = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
        .fetch_all(&mut *connection)
        .await?
        .iter()
        .map(|row| row.get::<String, _>(0))
        .collect();
    let has = |name: &str| tables.iter().any(|table| table == name);
    if !has("orchestration_v2_projection_turn_items") {
        return Ok(Vec::new());
    }
    let item_columns = columns(connection, "orchestration_v2_projection_turn_items").await?;
    let ordered = if item_columns.iter().any(|column| column == "ordinal") {
        "thread_id, ordinal, turn_item_id"
    } else {
        "thread_id, updated_at, turn_item_id"
    };

    let mut threads: Vec<(Thread, Vec<Item>)> = Vec::new();
    if has("orchestration_v2_projection_threads") {
        let thread_columns = columns(connection, "orchestration_v2_projection_threads").await?;
        let payload = if thread_columns.iter().any(|column| column == "payload_json") {
            "payload_json"
        } else {
            "'{}'"
        };
        for row in sqlx::query(AssertSqlSafe(format!(
            "SELECT thread_id, title, {payload} FROM orchestration_v2_projection_threads ORDER BY thread_id"
        )))
        .fetch_all(&mut *connection)
        .await?
        {
            let payload: Value = serde_json::from_str(&row.get::<String, _>(2)).unwrap_or(Value::Null);
            threads.push((
                Thread {
                    id: row.get(0),
                    title: row.get(1),
                    model: payload
                        .pointer("/modelSelection/model")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    parent: payload
                        .pointer("/lineage/parentThreadId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                },
                Vec::new(),
            ));
        }
    }

    for row in sqlx::query(AssertSqlSafe(format!(
        "SELECT turn_item_id, thread_id, type, status, updated_at, payload_json \
         FROM orchestration_v2_projection_turn_items ORDER BY {ordered}"
    )))
    .fetch_all(&mut *connection)
    .await?
    {
        let thread_id: String = row.get(1);
        let item = Item {
            id: row.get(0),
            kind: row.get(2),
            status: row.get(3),
            updated_at: row.get(4),
            payload: serde_json::from_str(&row.get::<String, _>(5)).unwrap_or(Value::Null),
        };
        match threads.iter_mut().find(|(thread, _)| thread.id == thread_id) {
            Some((_, items)) => items.push(item),
            None => threads.push((
                Thread {
                    id: thread_id,
                    title: String::new(),
                    model: None,
                    parent: None,
                },
                vec![item],
            )),
        }
    }

    Ok(threads)
}

/// A table's columns. `table` is one of the names above, never input.
async fn columns(connection: &mut SqliteConnection, table: &str) -> laravel::Result<Vec<String>> {
    Ok(
        sqlx::query(AssertSqlSafe(format!("SELECT name FROM pragma_table_info('{table}')")))
            .fetch_all(connection)
            .await?
            .iter()
            .map(|row| row.get::<String, _>(0))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::agent_sessions::metrics;
    use serde_json::json;

    fn item(id: &str, kind: &str, status: &str, at: &str, payload: Value) -> Item {
        Item {
            id: id.to_owned(),
            kind: kind.to_owned(),
            status: status.to_owned(),
            updated_at: at.to_owned(),
            payload,
        }
    }

    fn thread() -> (Thread, Vec<Item>) {
        (
            Thread {
                id: "thr-a".to_owned(),
                title: "Fix the build".to_owned(),
                model: Some("claude-opus-5-5".to_owned()),
                parent: None,
            },
            vec![
                item(
                    "i1",
                    "user_message",
                    "completed",
                    "2026-12-16T19:00:00Z",
                    json!({"createdBy": "user", "text": "Fix the failing test"}),
                ),
                item(
                    "i2",
                    "reasoning",
                    "completed",
                    "2026-12-16T19:00:01Z",
                    json!({"text": "Thinking."}),
                ),
                item(
                    "i3",
                    "command_execution",
                    "failed",
                    "2026-12-16T19:00:03Z",
                    json!({"input": "cargo test", "output": "error", "startedAt": "2026-12-16T19:00:02Z"}),
                ),
                item(
                    "i4",
                    "command_execution",
                    "completed",
                    "2026-12-16T19:00:05Z",
                    json!({"input": "cargo test", "output": "ok"}),
                ),
                item(
                    "i5",
                    "command_execution",
                    "completed",
                    "2026-12-16T19:00:06Z",
                    json!({"input": "git commit -am fix && gh pr create --fill"}),
                ),
                item(
                    "i6",
                    "user_message",
                    "completed",
                    "2026-12-16T19:00:07Z",
                    json!({"createdBy": "agent", "text": "a subagent's task"}),
                ),
                item(
                    "i7",
                    "assistant_message",
                    "completed",
                    "2026-12-16T19:00:08Z",
                    json!({"text": "Done."}),
                ),
                item("i8", "error", "failed", "2026-12-16T19:00:09Z", json!({})),
            ],
        )
    }

    #[test]
    fn a_thread_is_one_session() {
        let (thread, items) = thread();
        let parsed = parse(&thread, &items).expect("a session");

        assert_eq!(parsed.key, "thr-a");
        assert_eq!(parsed.member, "thr-a");
        assert_eq!(parsed.title.as_deref(), Some("Fix the build"));
        let metrics = metrics::of(&parsed.events);
        assert_eq!(metrics.prompts, 1);
        assert_eq!(metrics.tool_calls, 3);
        assert_eq!(metrics.tool_errors, 1);
        assert_eq!(metrics.retries, 1);
        assert_eq!(metrics.commits, 1);
        assert!(metrics.pull_opened);
        assert_eq!(metrics.errors, 1);
        assert_eq!(metrics.models, ["claude-opus-5-5"]);
        assert_eq!(metrics.duration_seconds, 9);
    }

    #[test]
    fn a_page_shows_each_item() {
        let (_, items) = thread();
        let kinds: Vec<EntryKind> = entries(&items).into_iter().map(|entry| entry.kind).collect();

        assert_eq!(
            kinds,
            [
                EntryKind::Prompt,
                EntryKind::Thinking,
                EntryKind::Tool,
                EntryKind::Result,
                EntryKind::Tool,
                EntryKind::Result,
                EntryKind::Tool,
                EntryKind::Result,
                EntryKind::Prompt,
                EntryKind::Reply,
                EntryKind::Result,
            ]
        );
    }
}
