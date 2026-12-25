//! The text of a Box's page, of the prompt the model writes it from, and of a repository's page:
//! kitchen-setup's `summary.py` without its run record (time, cost, tool counts), which the
//! Kitchen does not count.

use std::fmt::Write as _;

use laravel::time::Timestamp;

use crate::actions::transcript::{self, Entry, EntryKind, Session};
use crate::http::handlers::launch::target_props;
use crate::models::{Archive, Summary};

/// How much of the sessions the model reads, in characters: the start and the end, when there
/// is more.
pub const DIGEST_LIMIT: usize = 120_000;
pub const ERROR_CHARS: usize = 300;
const TOOL_CHARS: usize = 200;
const FAILED_CHARS: usize = 600;
const SUBAGENT_CHARS: usize = 600;
pub const NO_SESSION: &str = "No Claude Code session on this box.";

pub fn one_line(text: &str, limit: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(limit) {
        Some((cut, _)) => format!("{}…", &flat[..cut]),
        None => flat,
    }
}

/// A main session as the model reads it: prompts and replies in full, a tool call a line,
/// failed results clipped.
fn session_text(session: &Session, entries: &[Entry]) -> String {
    let failed: Vec<&Entry> = entries
        .iter()
        .filter(|entry| entry.kind == EntryKind::Result && entry.error)
        .collect();
    let times: Vec<&str> = entries
        .iter()
        .map(|entry| entry.at.as_str())
        .filter(|at| !at.is_empty())
        .collect();
    let mut out = vec![match (times.first(), times.last()) {
        (Some(first), Some(last)) => format!(
            "## Session {}, {} to {} UTC",
            session.id,
            first.get(..16).unwrap_or(first),
            last.get(..16).unwrap_or(last)
        ),
        _ => format!("## Session {}", session.id),
    }];
    let mut seen: Vec<(EntryKind, &str)> = Vec::new();
    let mut cost = "";
    for entry in entries {
        match entry.kind {
            EntryKind::Title | EntryKind::PullRequest => {
                if !seen.contains(&(entry.kind, entry.text.as_str())) {
                    seen.push((entry.kind, entry.text.as_str()));
                    let label = if entry.kind == EntryKind::Title {
                        "Title"
                    } else {
                        "Pull request"
                    };
                    out.push(format!("{label}: {}", entry.text));
                }
            }
            EntryKind::Cost => cost = &entry.text,
            EntryKind::Prompt => out.push(format!("PROMPT:\n{}", entry.text.trim())),
            EntryKind::Reply => out.push(format!("AGENT:\n{}", entry.text.trim())),
            EntryKind::Tool => {
                out.push(format!("- {}: {}", entry.name, one_line(&entry.text, TOOL_CHARS)));
                if let Some(result) = failed
                    .iter()
                    .find(|result| !entry.r#ref.is_empty() && result.r#ref == entry.r#ref)
                {
                    out.push(format!("  failed: {}", one_line(&result.text, FAILED_CHARS)));
                }
            }
            EntryKind::Result if entry.error && entry.r#ref.is_empty() => {
                out.push(format!("  failed: {}", one_line(&entry.text, FAILED_CHARS)));
            }
            EntryKind::Result | EntryKind::Thinking => {}
        }
    }
    if !cost.is_empty() {
        out.push(format!("Cost: {cost}"));
    }

    out.join("\n")
}

/// A subagent folded into a line: what it was asked, and what it answered last.
fn subagent_text(session: &Session, entries: &[Entry]) -> String {
    let asked = entries
        .iter()
        .find(|entry| entry.kind == EntryKind::Prompt)
        .map_or("", |entry| entry.text.as_str());
    let said = entries
        .iter()
        .rev()
        .find(|entry| entry.kind == EntryKind::Reply)
        .map_or("", |entry| entry.text.as_str());

    format!(
        "- subagent {}: asked {:?}; answered {:?}",
        session.id,
        one_line(asked, SUBAGENT_CHARS),
        one_line(said, SUBAGENT_CHARS)
    )
}

/// The Box's Claude Code work as the model reads it, oldest session first, each followed by its
/// subagents. Past `limit` characters it keeps the start and the end, and says how much it cut.
pub fn digest(sessions: Vec<(Session, Vec<Entry>)>, limit: usize) -> String {
    let entries_of = |session: &Session| {
        sessions
            .iter()
            .find(|(found, _)| found.path == session.path)
            .map_or(&[][..], |(_, entries)| entries.as_slice())
    };
    let mut groups: Vec<Vec<String>> = Vec::new();
    for (session, subagent) in transcript::tree(sessions.iter().map(|(session, _)| session.clone()).collect()) {
        let text = if subagent {
            subagent_text(&session, entries_of(&session))
        } else {
            session_text(&session, entries_of(&session))
        };
        match groups.last_mut() {
            Some(group) if subagent => group.push(text),
            _ => groups.push(vec![text]),
        }
    }
    let text = groups.into_iter().rev().flatten().collect::<Vec<_>>().join("\n\n");

    let length = text.chars().count();
    if length <= limit {
        return text;
    }
    let note = format!("\n\n[… {} characters cut from the middle …]\n\n", length - limit);
    let half = limit.saturating_sub(note.chars().count()) / 2;
    let start: String = text.chars().take(half).collect();
    let end: String = text.chars().skip(length - half).collect();

    format!("{start}{note}{end}")
}

pub fn prompt(summary: &Summary, digest: &str) -> laravel::Result<String> {
    let target = target_props(&summary.target()?.into());
    let label = target["label"].as_str().unwrap_or_default();
    let url = target["github_url"].as_str().unwrap_or_default();
    let title = summary.title.as_deref().unwrap_or_default();

    Ok(format!(
        r#"Below are the Claude Code sessions of a box, a machine where an agent worked on {label} ({url}): "{title}". Write the page that the company keeps about this work once the box is gone.

Write Markdown, no frontmatter and no title: the page adds both. Use these sections, each a heading `##`, and leave
out one that would be empty:

- Result: what was done, and where it ended up, in two or three sentences.
- Decisions: each choice the agent or the person made, and why.
- Blocked or surprising: what stopped or slowed the work: the environment, missing access, a wrong assumption.
- Open: what is left to do.
- Lessons: what to change so that the next run goes better, one line each, starting with where the change belongs
  in bold: **repo** (its AGENTS.md, its setup, its tests), **box** (the image, the tools on it, its access),
  **skill** (the skill the agent followed), **kitchen** (the launch, the Kitchen) or **person** (the issue,
  the brief). Only what these sessions show; none when nothing went wrong.
- Links: the pull requests and issues the sessions name, as links.

Take facts from the sessions only; when they do not say, do not guess. Never write a token, a key, a password or a
private IP address, even when the sessions show one. Write short, plain sentences, one thought each, in the
present or past tense, and name the agent as "the agent"; no praise, no filler. Stay under 450 words.

The sessions, oldest first. PROMPT is the person, AGENT the agent's reply, a line `- Tool: input` a tool call:

{digest}
"#
    ))
}

fn day(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d").to_string()
}

fn moment(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

fn slug_part(text: &str) -> String {
    let mut part = String::new();
    for c in text.to_lowercase().chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '-'
        };
        if !(c == '-' && part.ends_with('-')) {
            part.push(c);
        }
    }
    let part = part.trim_matches('-');

    if part.is_empty() {
        "x".to_owned()
    } else {
        part.to_owned()
    }
}

/// The slug of the first page of a Box's name on the day of its delete. `brain::slug_of` decides
/// the slug a summary gets.
pub fn run_slug(summary: &Summary) -> String {
    format!(
        "boxes/{}/{}/{}-{}",
        slug_part(&summary.owner),
        slug_part(&summary.repo),
        slug_part(&summary.machine),
        day(summary.deleted_at)
    )
}

pub fn repo_slug(owner: &str, repo: &str) -> String {
    format!("repos/{}/{}", slug_part(owner), slug_part(repo))
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// The whole page. The same inputs give the same page.
pub fn page(summary: &Summary, archive: &Archive, body: &str) -> laravel::Result<String> {
    let target = target_props(&summary.target()?.into());
    let label = target["label"].as_str().unwrap_or_default();
    let url = target["github_url"].as_str().unwrap_or_default();
    let title = match &summary.title {
        Some(title) if !title.is_empty() => format!("{label}: {title}"),
        _ => label.to_owned(),
    };
    let number_key = match summary.kind.as_str() {
        "issues" => "issue",
        "pull" => "pull",
        _ => "target",
    };
    let app_url = laravel::config().app.url.trim_end_matches('/').to_owned();

    let mut content = String::from("---\ntype: note\n");
    let _ = writeln!(content, "title: {}", quoted(&title));
    content.push_str("record: \"box-run\"\n");
    let _ = writeln!(
        content,
        "repo: {}",
        quoted(&format!("{}/{}", summary.owner, summary.repo))
    );
    let _ = writeln!(content, "{number_key}: {}", summary.number.unwrap_or(0));
    let _ = writeln!(content, "login: {}", quoted(&summary.login));
    let _ = writeln!(content, "machine: {}", quoted(&summary.machine));
    let _ = writeln!(content, "deleted: {}", quoted(&day(summary.deleted_at)));
    content.push_str("---\n\n");
    let _ = write!(
        content,
        "# {title}\n\nBox `{}`, launched by {} on the branch `{}` {}, deleted {}. [{label}]({url}) · [the sessions]({app_url}/archives/{}) · all runs of this repo: [[{}]]\n\n{}\n",
        summary.machine,
        summary.login,
        archive.branch,
        moment(archive.launched_at),
        moment(summary.deleted_at),
        archive.id,
        repo_slug(&summary.owner, &summary.repo),
        body.trim()
    );

    Ok(content)
}

/// A repository's page: every written run of its Boxes, newest first.
pub fn rollup(owner: &str, repo: &str, runs: &[Summary]) -> laravel::Result<(String, String)> {
    let title = format!("{owner}/{repo}: the runs of its boxes");
    let mut content = format!(
        "---\ntype: note\ntitle: {}\nrecord: \"repo-runs\"\nrepo: {}\nruns: {}\n---\n\n# {title}\n\n",
        quoted(&title),
        quoted(&format!("{owner}/{repo}")),
        runs.len()
    );
    let _ = write!(
        content,
        "{} {}. Written by the Kitchen again with each deleted box.\n\n## Runs\n\n| Deleted | Target | Who | Page |\n|---|---|---|---|\n",
        runs.len(),
        if runs.len() == 1 { "run" } else { "runs" }
    );
    for run in runs {
        let label = run.target()?.to_string();
        let title = one_line(run.title.as_deref().unwrap_or_default(), 50).replace('|', "/");
        let _ = writeln!(
            content,
            "| {} | {label} {title} | {} | [[{}]] |",
            day(run.deleted_at),
            run.login,
            run.slug.clone().unwrap_or_else(|| run_slug(run))
        );
    }

    Ok((repo_slug(owner, repo), content))
}
