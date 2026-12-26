//! MCP's session tools (#519): a running Box's sessions read live, and every session the index
//! holds, of a running Box's capture or a deleted Box's archive, read from the archive with the
//! web's access rules and redaction. Nothing here decides who sees what: a running Box asks
//! `sessions::viewable`, an archive `explorer::open_archive` (the rule of a session's page), and
//! the search `explorer::Visible::of`.

use laravel::db;
use laravel::prelude::*;
use serde_json::{Map, Value, json};

use crate::actions::agent_sessions::explorer::{self, SessionFilters, Source, Visible};
use crate::actions::agent_sessions::{detail, index};
use crate::actions::github::GitHubSource;
use crate::actions::sessions::{self, BoxState, SessionId};
use crate::actions::visibility::Viewer;
use crate::http::handlers::stats_session_exports;
use crate::models::{Agent, AgentSession, Archive, BoxId, BoxRecord, User};

const SOURCE: GitHubSource<'static> = GitHubSource::Mcp;

/// What a `box` argument names for the session tools.
pub(super) enum Subject {
    /// A Box with a record: its sessions are read live from the Machine.
    Live(BoxRecord),
    /// An archive or a capture: its sessions are read from the index and the file.
    Archived(Archive),
}

/// An archive's handle, `A-` and its row's id, as `/archives/{id}` names it.
pub(super) struct ArchiveRef(pub(super) u64);

impl std::str::FromStr for ArchiveRef {
    type Err = ();

    fn from_str(typed: &str) -> Result<Self, ()> {
        let digits = typed
            .strip_prefix("A-")
            .or_else(|| typed.strip_prefix("a-"))
            .ok_or(())?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(());
        }
        digits.parse().map(Self).map_err(|_| ())
    }
}

fn handle(archive: &Archive) -> String {
    format!("A-{}", archive.id)
}

/// What `box` names, before anyone's access is asked: an archive `A-7`; a Box with a record by
/// its machine name (`Tool::call` turned `B-42` of a Box with a record into it); else a deleted
/// Box by its ID or machine name, through its newest deleted archive. A Box whose machine name is
/// the typed text wins over an archive's handle.
pub(super) async fn subject(typed: &str) -> laravel::Result<Subject> {
    if let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(typed)).await? {
        return Ok(Subject::Live(record));
    }
    let archive = match (typed.parse::<ArchiveRef>(), typed.parse::<BoxId>()) {
        (Ok(ArchiveRef(id)), _) => Archive::find(id).await?,
        (_, Ok(BoxId(id))) => newest_deleted(Archive::query().filter(Archive::box_id.eq(id))).await?,
        _ => newest_deleted(Archive::query().filter(Archive::machine.eq(typed))).await?,
    };

    archive.map(Subject::Archived).or_abort(404)
}

/// The newest deleted archive of a Box, the one its statistics are read through: a row set aside
/// only when the Box has no other.
pub(super) async fn newest_deleted(query: db::Builder<Archive>) -> laravel::Result<Option<Archive>> {
    query
        .filter(Archive::deleted_at.is_not_null())
        .order_by(db::raw!("unreadable IS NOT NULL"))
        .order_by(Archive::deleted_at.desc())
        .order_by(Archive::id.desc())
        .first()
        .await
}

/// Where a running Box's sessions are read when its Machine is gone.
#[derive(Clone, Copy)]
pub(super) enum Gone<'a> {
    /// Through its newest deleted archive, when it has one (a lost Box keeps its record).
    ToArchive,
    /// Nowhere: a Workstation reads a Box's current lifetime alone. The error names what was typed.
    Refused(&'a str),
}

impl Gone<'_> {
    async fn archive_of(self, record: &BoxRecord) -> laravel::Result<Option<Archive>> {
        match self {
            Self::ToArchive => newest_deleted(Archive::query().filter(Archive::box_id.eq(record.id))).await,
            Self::Refused(typed) => Err(super::workstation::NotYours::Box(typed.to_owned()).into()),
        }
    }
}

pub(super) async fn call(user: &User, name: &str, args: &Value) -> laravel::Result<Value> {
    match name {
        "search_sessions" => {
            let mut viewer = Viewer::new(SOURCE, user);
            let mut visible = Visible::of(&mut viewer).await?;
            let mut answer = search(&mut visible, args).await?;
            answer["github_error"] = json!(viewer.github_error());
            Ok(answer)
        }
        "session_export" => {
            let lines = stats_session_exports::jsonl_lines(SOURCE, user, &filters_of(args)?).await?;
            Ok(export_answer(&lines))
        }
        "list_sessions" => list(user, subject(box_arg(args)).await?, Gone::ToArchive).await,
        "read_session" => read(user, subject(box_arg(args)).await?, args, Gone::ToArchive).await,
        "session_prompts" => prompts(user, subject(box_arg(args)).await?, args, Gone::ToArchive).await,
        _ => Err(laravel::abort(404)),
    }
}

pub(super) fn export_answer(lines: &str) -> Value {
    json!({"sessions": lines.lines().count(), "limit": explorer::EXPORT_LIMIT, "jsonl": lines})
}

pub(super) async fn list(user: &User, subject: Subject, gone: Gone<'_>) -> laravel::Result<Value> {
    let archive = match subject {
        Subject::Archived(archive) => archive,
        Subject::Live(record) => {
            let record = sessions::viewable(SOURCE, user, &record.machine).await?;
            let listed = sessions::of_box(&record).await?;
            match listed.state {
                BoxState::Absent => match gone.archive_of(&record).await? {
                    Some(archive) => archive,
                    None => return Ok(json!(listed)),
                },
                BoxState::Stopped => return Err(laravel::abort_with(409, "The Box is stopped.")),
                _ => return Ok(json!(listed)),
            }
        }
    };
    let (source, _) = explorer::open_archive(SOURCE, user, archive.clone()).await?;
    let found = explorer::of_archive(archive.id).await?;
    let mut visible = Visible::one(archive.id, source);
    let rows = explorer::rows(&mut visible, found.clone(), &SessionFilters::default()).await?;
    let sessions: Vec<Value> = found
        .iter()
        .zip(rows)
        .map(|(session, row)| with_read(row, &archive, session))
        .collect::<laravel::Result<_>>()?;

    Ok(json!({
        "box": handle(&archive),
        "machine": archive.machine,
        "box_id": archive.box_id.map(BoxId),
        "state": state_of(&archive),
        "indexed": indexed(&archive),
        "sessions": sessions,
    }))
}

pub(super) async fn read(user: &User, subject: Subject, args: &Value, gone: Gone<'_>) -> laravel::Result<Value> {
    let agent = agent_of(args)?;
    let from = args["from"].as_u64();
    let archive = match subject {
        Subject::Archived(archive) => archive,
        Subject::Live(record) => {
            let record = sessions::viewable(SOURCE, user, &record.machine).await?;
            if agent == Agent::T3 {
                return Err(laravel::abort_with(
                    422,
                    "Read a running Box's T3 threads with show_thread; search_sessions gives a captured thread's read.",
                ));
            }
            let id: SessionId = args["session"]
                .as_str()
                .unwrap_or_default()
                .parse()
                .map_err(|_| laravel::abort(404))?;
            let native = sessions::native_named(Some(agent.word()))?;
            let read = sessions::on_box_from(&record, native, id, from).await?;
            match read.state {
                BoxState::Absent => match gone.archive_of(&record).await? {
                    Some(archive) => archive,
                    None => return Ok(json!(read)),
                },
                BoxState::Stopped => return Err(laravel::abort_with(409, "The Box is stopped.")),
                _ => return Ok(json!(read)),
            }
        }
    };
    let (session, source) = indexed_session(user, archive.clone(), agent, args).await?;
    let known = explorer::redactor_of(&source).await?;
    let chunk = detail::chunk(&session, &archive, from, &known).await?;

    Ok(json!({
        "box": handle(&archive),
        "machine": archive.machine,
        "box_id": archive.box_id.map(BoxId),
        "state": state_of(&archive),
        "agent": session.agent,
        "session": session.session_key,
        "chunk": chunk,
    }))
}

pub(super) async fn prompts(user: &User, subject: Subject, args: &Value, gone: Gone<'_>) -> laravel::Result<Value> {
    let agent = agent_of(args)?;
    let archive = match subject {
        Subject::Archived(archive) => archive,
        Subject::Live(record) => {
            let record = sessions::viewable(SOURCE, user, &record.machine).await?;
            // A running Box's prompts are what the index read from its capture.
            match crate::actions::archives::capture_of(&record).await? {
                Some(capture) => capture,
                None => gone.archive_of(&record).await?.or_abort(404)?,
            }
        }
    };
    let (session, source) = indexed_session(user, archive.clone(), agent, args).await?;
    let known = explorer::redactor_of(&source).await?;

    Ok(json!({
        "box": handle(&archive),
        "agent": session.agent,
        "session": session.session_key,
        "prompts": explorer::prompts(&session, &known).await?,
    }))
}

/// The indexed session `session` of `agent` in an archive the person may open. The archive's
/// access is the rule of the session's page (`explorer::open`).
async fn indexed_session(
    user: &User,
    archive: Archive,
    agent: Agent,
    args: &Value,
) -> laravel::Result<(AgentSession, Source)> {
    let key = args["session"].as_str().unwrap_or_default();
    let id = archive.id;
    let (source, _) = explorer::open_archive(SOURCE, user, archive).await?;
    let session = explorer::of_archive(id)
        .await?
        .into_iter()
        .find(|session| session.agent == agent && session.session_key == key)
        .or_abort(404)?;

    Ok((session, source))
}

/// The explorer's list over `visible`, which is all a caller may see: the filters narrow it and
/// nothing is taken out after the query, so the totals and pages count no other session.
pub(super) async fn search(visible: &mut Visible, args: &Value) -> laravel::Result<Value> {
    let filters = filters_of(args)?;
    let listing = explorer::list(visible, &filters).await?;
    let ids: Vec<u64> = listing.sessions.iter().map(|row| row.id).collect();
    let found = AgentSession::query().filter(AgentSession::id.is_in(ids)).get().await?;
    let archives = Archive::query()
        .filter(Archive::id.is_in(found.iter().map(|session| session.archive_id).collect::<Vec<_>>()))
        .get()
        .await?;
    let mut answer = json!(listing);
    let rows = listing
        .sessions
        .into_iter()
        .map(|row| {
            let session = found.iter().find(|session| session.id == row.id).or_abort(404)?;
            let archive = archives
                .iter()
                .find(|archive| archive.id == session.archive_id)
                .or_abort(404)?;
            with_read(row, archive, session)
        })
        .collect::<laravel::Result<Vec<_>>>()?;
    answer["sessions"] = json!(rows);

    Ok(answer)
}

/// A row of the explorer's list with `read`, the arguments `read_session` and `session_prompts`
/// take for it as they are.
fn with_read(row: explorer::Row, archive: &Archive, session: &AgentSession) -> laravel::Result<Value> {
    let mut value = serde_json::to_value(row)?;
    if let Value::Object(fields) = &mut value {
        fields.remove("href");
        fields.insert("archive".into(), json!(handle(archive)));
        fields.insert(
            "read".into(),
            json!({"box": handle(archive), "session": session.session_key, "agent": session.agent}),
        );
    }

    Ok(value)
}

fn box_arg(args: &Value) -> &str {
    args["box"].as_str().unwrap_or_default()
}

fn agent_of(args: &Value) -> laravel::Result<Agent> {
    match args["agent"].as_str() {
        None => Ok(Agent::Claude),
        Some(word) => Agent::named(word).ok_or_else(|| laravel::abort(404)),
    }
}

/// `deleted` for a deleted Box's archive, `captured` for a running Box's capture.
fn state_of(archive: &Archive) -> &'static str {
    match archive.deleted_at {
        Some(_) => "deleted",
        None => "captured",
    }
}

/// Whether the index has read the archive's file as it is now: `indexed`, `pending` (not yet, so
/// its sessions may be missing), or `failed` (the index could not read it and stopped trying).
fn indexed(archive: &Archive) -> &'static str {
    let read = archive.indexed_sha256.as_deref() == Some(archive.tar_sha256.as_str())
        && archive.index_version >= index::CURRENT_INDEX_VERSION;
    match (read, &archive.index_error) {
        (true, None) => "indexed",
        (true, Some(_)) => "failed",
        (false, _) => "pending",
    }
}

/// The explorer's filters from the tool's arguments: each named as in the page's query string,
/// numbers as their text.
pub(super) fn filters_of(args: &Value) -> laravel::Result<SessionFilters> {
    let fields: Map<String, Value> = args
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            (name.clone(), Value::String(text))
        })
        .collect();

    serde_json::from_value(Value::Object(fields)).map_err(|_| laravel::abort(422))
}
