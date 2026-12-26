use laravel::auth::Authenticated;
use laravel::http::Download;
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::agent_sessions::explorer::{self, Row, SessionFilters, Visible};
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::models::{AgentSession, User};

/// The sessions the list's filters match, with their prompts, one JSON object a line (#436). The
/// same sessions the list shows the person, at most `explorer::EXPORT_LIMIT`, every text redacted.
/// No archive's bytes.
pub async fn jsonl(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Query(filters): Query<SessionFilters>,
) -> laravel::Result<Download> {
    let lines = jsonl_lines(GitHubSource::Session(&session), &user, &filters).await?;

    Ok(Download::new("sessions.jsonl", lines))
}

/// The lines of [`jsonl`], for the page and for MCP's `session_export`.
pub async fn jsonl_lines(source: GitHubSource<'_>, user: &User, filters: &SessionFilters) -> laravel::Result<String> {
    let mut viewer = Viewer::new(source, user);
    let mut visible = Visible::of(&mut viewer).await?;
    jsonl_lines_from(&mut visible, filters).await
}

/// The lines of [`jsonl_lines`] over the sessions of `visible` alone.
pub async fn jsonl_lines_from(visible: &mut Visible, filters: &SessionFilters) -> laravel::Result<String> {
    let mut lines = String::new();
    for Exported {
        row,
        prompts,
        notes,
        rebuilds,
    } in exported_from(visible, filters).await?
    {
        let mut object = serde_json::to_value(&row)?;
        object["notes"] = json!(notes);
        object["prompts"] = serde_json::to_value(&prompts)?;
        object["rebuild_turns"] = serde_json::to_value(&rebuilds)?;
        if let Value::Object(fields) = &mut object {
            fields.remove("snippet");
            fields.remove("href");
        }
        lines.push_str(&object.to_string());
        lines.push('\n');
    }

    Ok(lines)
}

/// The same as [`jsonl`], one row a session, its prompts in one cell.
pub async fn csv(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Query(filters): Query<SessionFilters>,
) -> laravel::Result<Download> {
    const COLUMNS: [&str; 30] = [
        "id",
        "agent",
        "box_id",
        "machine",
        "repository",
        "target_kind",
        "target_number",
        "launcher",
        "models",
        "started_at",
        "ended_at",
        "duration_seconds",
        "prompts",
        "tool_calls",
        "tool_errors",
        "retries",
        "input_tokens",
        "output_tokens",
        "cost_usd",
        "errors",
        "commits",
        "pushed_branch",
        "pull_opened",
        "pull_merged",
        "first_commit_seconds",
        "pull_seconds",
        "rating",
        "verdict",
        "title",
        "notes",
    ];
    // The turn columns follow `prompt_texts`, so a reader of the columns before #524 by position
    // reads what it read.
    const TURN_COLUMNS: [&str; 9] = [
        "turns",
        "context_tokens",
        "peak_context_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "rebuilds",
        "last_turn_cost_usd",
        "turn_cost_usd",
        "over_200k_share",
    ];
    // Behind those, for the same reason.
    const INSIGHT_COLUMNS: [&str; 11] = [
        "via",
        "effort",
        "permission_mode",
        "plan_mode",
        "cli_version",
        "model_seconds",
        "tool_seconds",
        "waiting_seconds",
        "interruptions",
        "tested",
        "loops",
    ];
    let mut csv =
        COLUMNS.join(",") + ",prompt_texts," + &TURN_COLUMNS.join(",") + "," + &INSIGHT_COLUMNS.join(",") + "\n";
    for Exported {
        row, prompts, notes, ..
    } in exported(GitHubSource::Session(&session), &user, &filters).await?
    {
        let object = serde_json::to_value(&row)?;
        let value = |column: &&str| match (column, &object[*column]) {
            (&"notes", _) => cell(notes.as_deref().unwrap_or_default()),
            (_, Value::Null) => String::new(),
            (_, Value::String(text)) => cell(text),
            (_, Value::Array(items)) => cell(
                &items
                    .iter()
                    .map(|item| item.as_str().map_or_else(|| item.to_string(), str::to_owned))
                    .collect::<Vec<_>>()
                    .join(";"),
            ),
            (_, other) => cell(&other.to_string()),
        };
        let mut cells: Vec<String> = COLUMNS.iter().map(value).collect();
        let texts: Vec<String> = prompts.into_iter().map(|prompt| prompt.text).collect();
        cells.push(cell(&texts.join("\n\n---\n\n")));
        cells.extend(TURN_COLUMNS.iter().chain(&INSIGHT_COLUMNS).map(value));
        csv.push_str(&cells.join(","));
        csv.push('\n');
    }

    Ok(Download::new("sessions.csv", csv))
}

/// A CSV cell: quoted when it must be, and never read as a formula by a spreadsheet, which also
/// reads one after a leading tab or carriage return.
fn cell(text: &str) -> String {
    let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

struct Exported {
    row: Row,
    prompts: Vec<explorer::Prompt>,
    notes: Option<String>,
    rebuilds: Vec<explorer::Rebuild>,
}

async fn exported(source: GitHubSource<'_>, user: &User, filters: &SessionFilters) -> laravel::Result<Vec<Exported>> {
    let mut viewer = Viewer::new(source, user);
    let mut visible = Visible::of(&mut viewer).await?;
    exported_from(&mut visible, filters).await
}

async fn exported_from(visible: &mut Visible, filters: &SessionFilters) -> laravel::Result<Vec<Exported>> {
    let sessions: Vec<AgentSession> = explorer::all_matching(visible, filters).await?;
    let rows = explorer::rows(visible, sessions.clone(), &SessionFilters::default()).await?;
    let mut exported = Vec::with_capacity(sessions.len());
    for (agent_session, row) in sessions.into_iter().zip(rows) {
        let known = visible.redactor(agent_session.archive_id).await?;
        let prompts = explorer::prompts(&agent_session, known).await?;
        let notes = agent_session.notes.as_deref().map(|notes| known.text(notes));
        let rebuilds = explorer::rebuilds_of(&agent_session).await?;
        exported.push(Exported {
            row,
            prompts,
            notes,
            rebuilds,
        });
    }

    Ok(exported)
}
