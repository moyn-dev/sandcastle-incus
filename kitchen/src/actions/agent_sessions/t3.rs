//! T3's sessions: one per thread of `~/.t3/userdata/statev2.sqlite`, whose turn items in order
//! are the person's prompts, the replies, the reasoning and the tool calls. The archive holds a
//! copy of the database made with SQLite's backup (`box_tar::PACK`); it is read here with the
//! SQLite the Kitchen links. `src/actions/activity.py` reads the same tables on a Box.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteRow};
use laravel::db::sqlx::{self, AssertSqlSafe, Connection, Row, TypeInfo, ValueRef};
use serde_json::Value;

use super::tools::{chars, json_text};
use super::{Event, Parsed, Signals, What, first_line, time, tool_input};
use crate::actions::transcript::{Entry, EntryKind};
use crate::models::Agent;

/// Where T3's database is in an archive.
pub const DATABASE: &str = ".t3/userdata/statev2.sqlite";

/// Whether an archive's file is T3's database: the Box's, or a copy a capture kept when threads
/// went from it (`capture_merge::KEPT`).
pub fn is_database(path: &str) -> bool {
    path == DATABASE
        || (path.starts_with(crate::actions::capture_merge::KEPT) && path.ends_with(&format!("/{DATABASE}")))
}

/// A thread's `member`: its id when it is in the Box's database, else `<database>#<id>`.
pub fn member(database: &str, thread: &str) -> String {
    if database == DATABASE {
        thread.to_owned()
    } else {
        format!("{database}#{thread}")
    }
}

/// The database and the thread a `member` names.
pub fn database_and_thread(member: &str) -> (&str, &str) {
    match member.split_once('#') {
        Some((database, thread)) if is_database(database) => (database, thread),
        _ => (DATABASE, member),
    }
}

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

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Thread {
    pub id: String,
    pub title: String,
    pub model: Option<String>,
    pub parent: Option<String>,
    /// The session key of the thread's active Claude Code or Codex session (#524), or of the Claude
    /// Code subagent it shows.
    pub native: Option<String>,
    /// The session key of every provider thread it ran on.
    pub ran_on: Vec<String>,
    /// T3's own words for what the thread runs with now.
    pub effort: Option<String>,
    pub permission: Option<String>,
    /// Whether the thread, or any run of it, was in plan mode.
    pub plan: Option<bool>,
    /// `None` when the database has no table of runs.
    pub runs: Option<Vec<Run>>,
    pub requests: Vec<Request>,
    /// Its worktree, else where its agent runs.
    pub directory: Option<String>,
}

/// One run of a thread: the agent's turn.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub status: String,
    pub completed_at: Option<String>,
}

/// A question or an approval T3 asked a person for.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: String,
    pub created_at: Option<String>,
    pub resolved_at: Option<String>,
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

    /// What a tool gave back, as text.
    pub(super) fn output(&self) -> String {
        ["output", "result"]
            .iter()
            .filter_map(|name| self.payload.get(*name))
            .map(json_text)
            .find(|text| !text.is_empty())
            .unwrap_or_default()
    }

    /// All that the agent sent the tool.
    fn whole(&self) -> Value {
        let mut whole: serde_json::Map<String, Value> = match self.payload.get("input") {
            Some(Value::Object(input)) => input.clone(),
            Some(input) => [("input".to_owned(), input.clone())].into_iter().collect(),
            None => serde_json::Map::new(),
        };
        let edited = ["diffStr", "oldStr", "newStr", "changes"];
        for name in edited.into_iter().chain(["fileName", "prompt"]) {
            if let Some(value) = self.payload.get(name) {
                whole.insert(name.to_owned(), value.clone());
            }
        }
        // An edit without its text is not known to be the one before it again.
        if self.kind == "file_change" && !edited.iter().any(|name| self.payload.get(*name).is_some()) {
            whole.insert("id".to_owned(), Value::String(self.id.clone()));
        }

        Value::Object(whole)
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
    let first_at = items.first().and_then(|item| time(Some(item.at())));
    events.extend(
        [
            thread.effort.clone().map(What::Effort),
            thread.permission.clone().map(What::Permission),
            thread.plan.map(What::Plan),
        ]
        .into_iter()
        .flatten()
        .map(|what| Event::new(first_at, what)),
    );
    for item in items {
        let at = time(Some(item.at()));
        match item.kind.as_str() {
            "user_message" if item.is_prompt() => {
                events.push(Event::new(at, What::Prompt(item.text("text").to_owned())))
            }
            "assistant_message" => events.push(Event::new(
                at,
                What::Said {
                    chars: chars(item.text("text")),
                },
            )),
            "reasoning" => events.push(Event::new(at, What::Said { chars: 0 })),
            // T3 writes these among the tool calls. The wait for an approval is in the thread's
            // requests, and an interrupt in its runs.
            "compaction" => events.push(Event::new(at, What::Compaction)),
            "approval_request" | "run_interrupt_result" => {}
            "error" => events.push(Event::new(at, What::Error)),
            _ if item.is_tool() => {
                events.push(Event::new(
                    at,
                    What::tool(&item.id, &item.tool_name(), item.tool_input(), &item.whole()),
                ));
                if item.ended() {
                    let mut what = match item.status.as_str() {
                        "interrupted" | "cancelled" => What::stopped(&item.id, &item.output()),
                        status => What::result(
                            &item.id,
                            status == "failed",
                            item.payload.get("exitCode").and_then(Value::as_i64),
                            &item.output(),
                        ),
                    };
                    // T3 says when a call was never carried out. One that a person cancelled may have waited
                    // for an approval.
                    if let What::Result { output, .. } = &mut what
                        && item.payload.get("toolNonExecutionKind").is_none_or(Value::is_null)
                    {
                        output.began |= matches!(item.status.as_str(), "completed" | "interrupted")
                            || (item.status == "cancelled" && output.chars > 0);
                    }
                    events.push(Event::new(time(Some(&item.updated_at)).or(at), what));
                }
            }
            _ => {}
        }
    }
    if items.is_empty() {
        return None;
    }
    for request in &thread.requests {
        let Some(asked_at) = time(request.created_at.as_deref()) else {
            continue;
        };
        events.push(Event::new(Some(asked_at), What::Question { id: request.id.clone() }));
        if let Some(answered_at) = time(request.resolved_at.as_deref()) {
            events.push(Event::new(
                Some(answered_at),
                What::result(&request.id, false, None, ""),
            ));
        }
    }
    for run in thread.runs.iter().flatten() {
        let Some(at) = time(run.completed_at.as_deref()) else {
            continue;
        };
        events.push(Event::new(
            Some(at),
            match run.status.as_str() {
                "interrupted" => What::Interrupted,
                _ => What::TurnEnd,
            },
        ));
    }
    let first_prompt = events.iter().find_map(|event| match &event.what {
        What::Prompt(text) => Some(text.as_str()),
        _ => None,
    });
    let title = first_line(&thread.title).or_else(|| first_prompt.and_then(first_line));

    Some(Parsed {
        agent: Agent::T3,
        key: thread.id.clone(),
        parent_key: thread.parent.clone(),
        member: thread.id.clone(),
        title,
        events,
        native_key: thread.native.clone(),
        ran_on: thread.ran_on.clone(),
        directory: thread.directory.clone(),
        signals: Signals {
            spans: true,
            turn_ends: thread.runs.is_some(),
            interruptions: thread.runs.is_some(),
        },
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

/// The ids of every thread of a copy of T3's database, as [`read`] finds them, without reading
/// their items.
pub async fn thread_ids(path: &Path) -> laravel::Result<BTreeSet<String>> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let read = thread_ids_from(&mut connection).await;
    connection.close().await?;

    read
}

async fn thread_ids_from(connection: &mut SqliteConnection) -> laravel::Result<BTreeSet<String>> {
    let tables: Vec<String> = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
        .fetch_all(&mut *connection)
        .await?
        .iter()
        .filter_map(|row| text(row, 0))
        .collect();
    let has = |name: &str| tables.iter().any(|table| table == name);
    if !has("orchestration_v2_projection_turn_items") {
        return Ok(BTreeSet::new());
    }
    let query = if has("orchestration_v2_projection_threads") {
        "SELECT thread_id FROM orchestration_v2_projection_threads \
         UNION SELECT thread_id FROM orchestration_v2_projection_turn_items"
    } else {
        "SELECT DISTINCT thread_id FROM orchestration_v2_projection_turn_items"
    };

    Ok(sqlx::query(query)
        .fetch_all(&mut *connection)
        .await?
        .iter()
        .filter_map(|row| text(row, 0))
        .collect())
}

async fn read_from(connection: &mut SqliteConnection) -> laravel::Result<Vec<(Thread, Vec<Item>)>> {
    let tables: Vec<String> = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table'")
        .fetch_all(&mut *connection)
        .await?
        .iter()
        .filter_map(|row| text(row, 0))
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
        let or = |column: &'static str, missing: &'static str| match thread_columns.iter().any(|name| name == column) {
            true => column,
            false => missing,
        };
        let payload = or("payload_json", "'{}'");
        let runtime_mode = or("runtime_mode", "NULL");
        let interaction_mode = or("interaction_mode", "NULL");
        let mut runs = match has(RUNS) {
            true => Some(runs(connection).await?),
            false => None,
        };
        let mut requests = match has(REQUESTS) {
            true => requests(connection).await?,
            false => HashMap::new(),
        };
        let mut directories = match has(SESSIONS) {
            true => directories(connection).await?,
            false => HashMap::new(),
        };
        let planned = match has(ATTEMPTS) {
            true => planned(connection).await?,
            false => HashSet::new(),
        };
        let natives = if has("orchestration_v2_projection_provider_threads") {
            provider_threads(connection).await?
        } else {
            Vec::new()
        };
        for row in sqlx::query(AssertSqlSafe(format!(
            "SELECT thread_id, title, {payload}, {runtime_mode}, {interaction_mode} \
             FROM orchestration_v2_projection_threads ORDER BY thread_id"
        )))
        .fetch_all(&mut *connection)
        .await?
        {
            let Some(id) = text(&row, 0) else {
                continue;
            };
            let payload = json(&row, 2);
            let native = native_of(
                &id,
                payload.get("activeProviderThreadId").and_then(Value::as_str),
                &natives,
            )
            .or_else(|| claude_subagent(&payload));
            let ran_on = natives
                .iter()
                .filter(|native| native.thread_id == id)
                .map(|native| native.native_id.clone())
                .collect();
            let runs = runs.as_mut().map(|runs| runs.remove(&id).unwrap_or_default());
            let effort = runs
                .iter()
                .flatten()
                .rev()
                .find_map(|(_, effort)| effort.clone())
                .or_else(|| effort_of(&payload));
            let plan = planned
                .contains(&id)
                .then_some(true)
                .or_else(|| text(&row, 4).map(|mode| mode == "plan"));
            let worktree = payload.get("worktreePath").and_then(Value::as_str);
            let directory = worktree.map(str::to_owned).or_else(|| directories.remove(&id));
            threads.push((
                Thread {
                    directory,
                    ran_on,
                    effort,
                    permission: text(&row, 3).filter(|mode| !mode.is_empty()),
                    plan,
                    runs: runs.map(|runs| runs.into_iter().map(|(run, _)| run).collect()),
                    requests: requests.remove(&id).unwrap_or_default(),
                    id,
                    title: text(&row, 1).unwrap_or_default(),
                    model: payload
                        .pointer("/modelSelection/model")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    // A person forks a thread to go on by another way: that is no subagent.
                    parent: payload
                        .pointer("/lineage/parentThreadId")
                        .filter(|_| {
                            payload.pointer("/lineage/relationshipToParent").and_then(Value::as_str) != Some("fork")
                        })
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    native,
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
        let Some(thread_id) = text(&row, 1) else {
            continue;
        };
        let item = Item {
            id: text(&row, 0).unwrap_or_default(),
            kind: text(&row, 2).unwrap_or_default(),
            status: text(&row, 3).unwrap_or_default(),
            updated_at: text(&row, 4).unwrap_or_default(),
            payload: json(&row, 5),
        };
        match threads.iter_mut().find(|(thread, _)| thread.id == thread_id) {
            Some((_, items)) => items.push(item),
            None => threads.push((
                Thread {
                    id: thread_id,
                    ..Thread::default()
                },
                vec![item],
            )),
        }
    }

    Ok(threads)
}

const RUNS: &str = "orchestration_v2_projection_runs";
const REQUESTS: &str = "orchestration_v2_projection_runtime_requests";
const ATTEMPTS: &str = "orchestration_v2_projection_run_attempts";
const SESSIONS: &str = "orchestration_v2_projection_provider_sessions";

/// Every thread's runs in order, each with the effort it ran with.
async fn runs(connection: &mut SqliteConnection) -> laravel::Result<HashMap<String, Vec<(Run, Option<String>)>>> {
    let mut runs: HashMap<String, Vec<(Run, Option<String>)>> = HashMap::new();
    for row in sqlx::query(
        "SELECT thread_id, status, completed_at, payload_json FROM orchestration_v2_projection_runs \
         ORDER BY thread_id, ordinal",
    )
    .fetch_all(connection)
    .await?
    {
        let Some(thread) = text(&row, 0) else {
            continue;
        };
        runs.entry(thread).or_default().push((
            Run {
                status: text(&row, 1).unwrap_or_default(),
                completed_at: text(&row, 2),
            },
            effort_of(&json(&row, 3)),
        ));
    }

    Ok(runs)
}

/// The effort of a model selection: an option `effort` or `reasoningEffort`, in T3's list of
/// options or its older object of them.
fn effort_of(payload: &Value) -> Option<String> {
    let options = payload.pointer("/modelSelection/options")?;
    ["effort", "reasoningEffort"]
        .iter()
        .find_map(|id| match options {
            Value::Array(options) => options
                .iter()
                .find(|option| option.get("id").and_then(Value::as_str) == Some(id))?
                .get("value"),
            options => options.get(*id),
        })
        .and_then(Value::as_str)
        .map(str::to_owned)
}

async fn requests(connection: &mut SqliteConnection) -> laravel::Result<HashMap<String, Vec<Request>>> {
    let mut requests: HashMap<String, Vec<Request>> = HashMap::new();
    for row in sqlx::query(
        "SELECT thread_id, runtime_request_id, created_at, resolved_at \
         FROM orchestration_v2_projection_runtime_requests ORDER BY created_at",
    )
    .fetch_all(connection)
    .await?
    {
        let (Some(thread), Some(id)) = (text(&row, 0), text(&row, 1)) else {
            continue;
        };
        requests.entry(thread).or_default().push(Request {
            id,
            created_at: text(&row, 2),
            resolved_at: text(&row, 3),
        });
    }

    Ok(requests)
}

/// Where each thread's agent runs.
async fn directories(connection: &mut SqliteConnection) -> laravel::Result<HashMap<String, String>> {
    Ok(
        sqlx::query("SELECT thread_id, payload_json FROM orchestration_v2_projection_provider_sessions")
            .fetch_all(connection)
            .await?
            .iter()
            .filter_map(|row| Some((text(row, 0)?, json(row, 1).get("cwd")?.as_str()?.to_owned())))
            .collect(),
    )
}

/// The threads with a run that started in plan mode.
async fn planned(connection: &mut SqliteConnection) -> laravel::Result<HashSet<String>> {
    Ok(
        sqlx::query("SELECT thread_id, payload_json FROM orchestration_v2_projection_run_attempts")
            .fetch_all(connection)
            .await?
            .iter()
            .filter(|row| {
                json(row, 1)
                    .pointer("/startedModes/interactionMode")
                    .and_then(Value::as_str)
                    == Some("plan")
            })
            .filter_map(|row| text(row, 0))
            .collect(),
    )
}

/// One provider thread of T3: a run of a thread on Claude Code or Codex, with that agent's own
/// session id.
struct ProviderThread {
    id: String,
    thread_id: String,
    updated_at: String,
    native_id: String,
}

async fn provider_threads(connection: &mut SqliteConnection) -> laravel::Result<Vec<ProviderThread>> {
    Ok(sqlx::query(
        "SELECT provider_thread_id, thread_id, updated_at, payload_json \
         FROM orchestration_v2_projection_provider_threads",
    )
    .fetch_all(connection)
    .await?
    .iter()
    .filter_map(|row| {
        Some(ProviderThread {
            id: text(row, 0)?,
            thread_id: text(row, 1)?,
            updated_at: text(row, 2).unwrap_or_default(),
            native_id: json(row, 3)
                .pointer("/nativeThreadRef/nativeId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())?
                .to_owned(),
        })
    })
    .collect())
}

/// The session key of the Claude Code subagent that a thread shows. T3 makes such a thread for each
/// call of Claude Code's own Agent tool, and names the subagent by the node it came from.
fn claude_subagent(payload: &Value) -> Option<String> {
    let node = payload.pointer("/forkedFrom/nodeId")?.as_str()?;
    let id = node.strip_prefix("node:provider:claudeAgent:native-item:task%3A")?;

    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())).then(|| format!("agent-{id}"))
}

/// The native session of a thread: its active provider thread's, else its newest one's.
fn native_of(thread: &str, active: Option<&str>, natives: &[ProviderThread]) -> Option<String> {
    let of_thread = || natives.iter().filter(|native| native.thread_id == thread);
    of_thread()
        .find(|native| Some(native.id.as_str()) == active)
        .or_else(|| of_thread().max_by(|a, b| a.updated_at.cmp(&b.updated_at)))
        .map(|native| native.native_id.clone())
}

/// A table's columns. `table` is one of the names above, never input.
async fn columns(connection: &mut SqliteConnection, table: &str) -> laravel::Result<Vec<String>> {
    Ok(
        sqlx::query(AssertSqlSafe(format!("SELECT name FROM pragma_table_info('{table}')")))
            .fetch_all(connection)
            .await?
            .iter()
            .filter_map(|row| text(row, 0))
            .collect(),
    )
}

/// A value of the Box's database as text: text as it is, a number written out, and `None` for
/// NULL or anything else. The Box wrote the database, so no value's type is trusted.
fn text(row: &SqliteRow, column: usize) -> Option<String> {
    let raw = row.try_get_raw(column).ok()?;
    if raw.is_null() {
        return None;
    }
    match raw.type_info().name() {
        "TEXT" => row.try_get::<String, _>(column).ok(),
        "INTEGER" => row.try_get::<i64, _>(column).ok().map(|number| number.to_string()),
        "REAL" => row.try_get::<f64, _>(column).ok().map(|number| number.to_string()),
        _ => None,
    }
}

/// A JSON value of the Box's database, `Null` when it is none.
fn json(row: &SqliteRow, column: usize) -> Value {
    text(row, column)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::agent_sessions::{insights, metrics};
    use crate::models::Tested;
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
                ..Thread::default()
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
                    json!({"input": "git commit -am fix && gh pr create --fill", "exitCode": 0}),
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
    fn a_call_that_was_cut_off_did_nothing_and_an_unknown_exit_passes_no_test() {
        let edit = item(
            "i1",
            "file_change",
            "completed",
            "2026-12-16T19:00:00Z",
            json!({"fileName": "a.rs"}),
        );
        let tested = |status: &str, payload: Value| {
            let items = [
                edit.clone(),
                item("i2", "command_execution", status, "2026-12-16T19:00:05Z", payload),
            ];
            let parsed = parse(&Thread::default(), &items).expect("a session");
            insights::of(&parsed, &metrics::of(&parsed.events)).0.tested
        };
        let test = |output: &str| json!({"input": "cargo test", "output": output});
        let ok = "test result: ok. 3 passed; 0 failed";

        assert_eq!(tested("interrupted", test(ok)), Some(Tested::Ran));
        assert_eq!(tested("cancelled", test(ok)), Some(Tested::Ran));
        assert_eq!(tested("completed", test("")), Some(Tested::Ran));
        assert_eq!(tested("cancelled", test("")), None, "nobody may have approved it");
        let denied = json!({"input": "cargo test", "toolNonExecutionKind": "permission-rule"});
        assert_eq!(tested("failed", denied.clone()), None);
        assert_eq!(tested("interrupted", denied), None);
        assert_eq!(tested("completed", test(ok)), Some(Tested::Passed));
        assert_eq!(
            tested("completed", json!({"input": "cargo test", "exitCode": 0})),
            Some(Tested::Ran)
        );
        for (status, pushed) in [
            ("completed", true),
            ("interrupted", false),
            ("cancelled", false),
            ("running", false),
        ] {
            let push = [item(
                "i1",
                "command_execution",
                status,
                "2026-12-16T19:00:05Z",
                json!({"input": "git push", "exitCode": 0}),
            )];
            let parsed = parse(&Thread::default(), &push).expect("a session");
            assert_eq!(metrics::of(&parsed.events).pushed_branch, pushed, "{status}");
        }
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
