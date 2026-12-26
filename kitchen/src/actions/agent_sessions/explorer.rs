//! The sessions explorer's list: which sessions a person may see, filtered, searched, sorted and
//! paged, as the Statistics page and the export read them.
//!
//! Who sees which session is not decided here. The Boxes a person sees come from
//! [`Viewer::lists`] (the rule `sessions::viewable` asks for a Box's sessions) and the deleted
//! Boxes' archives from [`box_list::deleted`] (`archives::readable_by`). A session is in the
//! list only when its archive is one of those: a deleted Box's archive, or the capture of a Box
//! the person sees. Every text goes through the archive's `Redactor` again when it is read.

use std::collections::HashMap;

use laravel::db;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;

use super::shown_title;
use crate::actions::box_list;
use crate::actions::boxes::{self, Access};
use crate::actions::github::GitHubSource;
use crate::actions::redact::Redactor;
use crate::actions::visibility::Viewer;
use crate::models::{
    Agent, AgentSession, AgentSessionPrompt, AgentSessionRebuild, Archive, BoxId, BoxRecord, Tested, User, Verdict, Via,
};

/// Sessions on one page of the list.
pub const PAGE_SIZE: u64 = 50;

/// The newest rebuilds the Statistics page lists.
pub const REBUILDS_SHOWN: u64 = 100;

/// The most sessions one export holds.
pub const EXPORT_LIMIT: u64 = 5000;

/// How many characters of a prompt a snippet shows before its first hit, and in all.
const SNIPPET_BEFORE: usize = 60;
const SNIPPET_CHARS: usize = 200;

/// How many characters of a prompt a search reads around its first hit, before redaction: room
/// for the snippet when redaction makes the text shorter.
const CORE_CHARS: usize = 2 * SNIPPET_CHARS;

/// The list's filters as the query string carries them, each optional. A value that does not
/// parse filters nothing.
#[laravel::query]
#[derive(Default)]
pub struct SessionFilters {
    pub repo: Option<String>,
    /// `B-42` or a Machine's name.
    #[serde(rename = "box")]
    pub box_ref: Option<String>,
    /// `7`, `#7`, `issue 7` or `pull 7`.
    pub target: Option<String>,
    pub launcher: Option<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    /// `YYYY-MM-DD`, the days the session started on, both included.
    pub from: Option<String>,
    pub to: Option<String>,
    /// Minutes.
    pub min_duration: Option<String>,
    pub max_duration: Option<String>,
    pub min_tokens: Option<String>,
    pub max_tokens: Option<String>,
    /// US dollars.
    pub min_cost: Option<String>,
    pub max_cost: Option<String>,
    /// Tokens: sessions whose largest context reached this (#524).
    pub min_peak_context: Option<String>,
    /// `0` to `1`: sessions that spent at least this share of their cost on turns with a context
    /// over 200,000 tokens.
    pub min_over_200k_share: Option<String>,
    /// `commit`, `pushed`, `pull`, `merged` or `none`.
    pub outcome: Option<String>,
    /// `yes` or `no`.
    pub errors: Option<String>,
    /// `1` to `5`, `rated` or `unrated`.
    pub rating: Option<String>,
    /// `yes`, `partly`, `no`, `evaluated` or `unevaluated`.
    pub verdict: Option<String>,
    /// `t3` or `direct`.
    pub via: Option<String>,
    /// The agent's own word, such as `high`, or `unknown`.
    pub effort: Option<String>,
    /// `passed`, `failed`, `ran`, `not_run` or `unknown`.
    pub tested: Option<String>,
    /// `yes` or `no`.
    pub loops: Option<String>,
    /// Words to find in the prompts.
    pub q: Option<String>,
    pub sort: Option<String>,
    /// `asc` or `desc`.
    pub dir: Option<String>,
    pub page: Option<String>,
}

/// What the sessions can be sorted by.
const SORTS: [&str; 11] = [
    "started",
    "duration",
    "tokens",
    "cost",
    "prompts",
    "tool_calls",
    "errors",
    "rating",
    "box",
    "peak_context",
    "over_200k_share",
];

impl SessionFilters {
    fn text(value: &Option<String>) -> Option<&str> {
        value.as_deref().map(str::trim).filter(|value| !value.is_empty())
    }

    fn number<T: std::str::FromStr>(value: &Option<String>) -> Option<T> {
        Self::text(value)?.parse().ok()
    }

    fn day(value: &Option<String>, days_after: i64) -> Option<Timestamp> {
        let day: laravel::time::civil::Date = Self::text(value)?.parse().ok()?;
        let start: Timestamp = format!("{day}T00:00:00Z").parse().ok()?;

        Some(start + laravel::time::SignedDuration::from_hours(24 * days_after))
    }

    pub fn page(&self) -> u64 {
        Self::number::<u64>(&self.page).unwrap_or(1).max(1)
    }

    pub fn sort(&self) -> &'static str {
        Self::text(&self.sort)
            .and_then(|sort| SORTS.into_iter().find(|known| *known == sort))
            .unwrap_or("started")
    }

    pub fn ascending(&self) -> bool {
        Self::text(&self.dir) == Some("asc")
    }

    /// The words of the search as FTS5 reads them: each one quoted, all of them needed.
    pub fn search(&self) -> Option<String> {
        let words: Vec<String> = self
            .search_words()
            .iter()
            .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
            .collect();

        (!words.is_empty()).then(|| words.join(" "))
    }

    /// The words of the search as the person typed them.
    pub fn search_words(&self) -> Vec<&str> {
        Self::text(&self.q).map_or_else(Vec::new, |q| q.split_whitespace().collect())
    }

    /// The filters that took, by name, for the page to show what it filtered by.
    pub fn shown(&self) -> HashMap<&'static str, String> {
        let fields: [(&'static str, &Option<String>); 27] = [
            ("repo", &self.repo),
            ("box", &self.box_ref),
            ("target", &self.target),
            ("launcher", &self.launcher),
            ("agent", &self.agent),
            ("model", &self.model),
            ("from", &self.from),
            ("to", &self.to),
            ("min_duration", &self.min_duration),
            ("max_duration", &self.max_duration),
            ("min_tokens", &self.min_tokens),
            ("max_tokens", &self.max_tokens),
            ("min_cost", &self.min_cost),
            ("max_cost", &self.max_cost),
            ("min_peak_context", &self.min_peak_context),
            ("min_over_200k_share", &self.min_over_200k_share),
            ("outcome", &self.outcome),
            ("errors", &self.errors),
            ("rating", &self.rating),
            ("verdict", &self.verdict),
            ("via", &self.via),
            ("effort", &self.effort),
            ("tested", &self.tested),
            ("loops", &self.loops),
            ("q", &self.q),
            ("sort", &self.sort),
            ("dir", &self.dir),
        ];

        fields
            .into_iter()
            .filter_map(|(name, value)| Some((name, Self::text(value)?.to_owned())))
            .collect()
    }
}

/// Where a session's archive comes from, which says how its texts are redacted.
#[derive(Debug, Clone)]
pub enum Source {
    /// The capture of a Box that exists: redacted with what the Box was given.
    Live(BoxRecord),
    /// A deleted Box's archive.
    Archived(Archive),
}

/// The archives whose sessions a person may see, each with its source, and a `Redactor` per
/// archive once one was needed.
pub struct Visible {
    sources: HashMap<u64, Source>,
    redactors: HashMap<u64, Redactor>,
}

impl Visible {
    /// The deleted Boxes' archives the person may read and the captures of the Boxes they see.
    /// A GitHub that does not answer hides other people's (`Viewer::github_error`).
    pub async fn of(viewer: &mut Viewer<'_>) -> laravel::Result<Self> {
        let mut seen = Vec::new();
        for record in BoxRecord::all().await? {
            let Ok(target) = record.target() else {
                continue;
            };
            if viewer
                .lists(record.user_id, record.audience(), target.repository())
                .await?
                .can_see()
            {
                seen.push(record);
            }
        }

        let mut sources = HashMap::new();
        for capture in Archive::query().filter(Archive::deleted_at.is_null()).get().await? {
            // A row from before Box IDs is its Box's by the Machine's name; a capture set aside
            // never is: the name may be another Box's by now.
            let record = seen.iter().find(|record| match capture.box_id {
                Some(box_id) => record.id == box_id,
                None => capture.unreadable.is_none() && record.machine == capture.machine,
            });
            if let Some(record) = record {
                sources.insert(capture.id, Source::Live(record.clone()));
            }
        }
        for (archive, _) in box_list::deleted(viewer).await? {
            sources.insert(archive.id, Source::Archived(archive));
        }

        Ok(Self {
            sources,
            redactors: HashMap::new(),
        })
    }

    /// The current captures of these Boxes and nothing else: what a Workstation's MCP access
    /// searches (ADR-0009, decision 18). A capture set aside, a deleted Box's archive and an
    /// earlier lifetime are not in it.
    pub async fn of_boxes(records: &[BoxRecord]) -> laravel::Result<Self> {
        let ids: Vec<u64> = records.iter().map(|record| record.id).collect();
        let captures = Archive::query()
            .filter(Archive::deleted_at.is_null() & Archive::unreadable.is_null() & Archive::box_id.is_in(ids))
            .get()
            .await?;
        let sources = captures
            .into_iter()
            .filter_map(|capture| {
                let record = records.iter().find(|record| Some(record.id) == capture.box_id)?;
                Some((capture.id, Source::Live(record.clone())))
            })
            .collect();

        Ok(Self {
            sources,
            redactors: HashMap::new(),
        })
    }

    /// One archive the person may open, as [`open_archive`] answered it.
    pub fn one(archive_id: u64, source: Source) -> Self {
        Self {
            sources: HashMap::from([(archive_id, source)]),
            redactors: HashMap::new(),
        }
    }

    pub fn archive_ids(&self) -> Vec<u64> {
        self.sources.keys().copied().collect()
    }

    pub fn source(&self, archive_id: u64) -> Option<&Source> {
        self.sources.get(&archive_id)
    }

    /// The `Redactor` of an archive the person may see.
    pub async fn redactor(&mut self, archive_id: u64) -> laravel::Result<&Redactor> {
        if !self.redactors.contains_key(&archive_id) {
            let redactor = match self.sources.get(&archive_id) {
                Some(Source::Live(record)) => Redactor::of_box(record).await?,
                Some(Source::Archived(archive)) => Redactor::of_archive(archive).await?,
                None => return Err(laravel::abort(404)),
            };
            self.redactors.insert(archive_id, redactor);
        }

        Ok(&self.redactors[&archive_id])
    }
}

/// One row of the list, every text redacted again.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub id: u64,
    pub href: String,
    pub agent: Agent,
    pub title: Option<String>,
    pub box_id: Option<BoxId>,
    pub machine: String,
    pub repository: String,
    pub target_kind: String,
    pub target_number: Option<u64>,
    pub launcher: Option<String>,
    pub models: Vec<String>,
    pub subagent: bool,
    /// The Box still exists: its session can be followed live.
    pub live: bool,
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    pub duration_seconds: i64,
    pub prompts: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub retries: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: Option<f64>,
    pub errors: i64,
    pub commits: i64,
    pub pushed_branch: bool,
    pub pull_opened: bool,
    pub pull_merged: bool,
    pub first_commit_seconds: Option<i64>,
    pub pull_seconds: Option<i64>,
    pub rating: Option<i64>,
    pub verdict: Option<Verdict>,
    /// Model calls and what they sent and cost (#524, `CONTEXT.md` "Turn").
    pub turns: i64,
    pub context_tokens: i64,
    pub peak_context_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub rebuilds: i64,
    pub last_turn_cost_usd: Option<f64>,
    pub turn_cost_usd: Option<f64>,
    pub over_200k_share: Option<f64>,
    /// What happened in it (`docs/session-insights.md`), `None` for what its agent does not record.
    pub via: Option<Via>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub plan_mode: Option<bool>,
    pub cli_version: Option<String>,
    pub model_seconds: Option<i64>,
    pub tool_seconds: Option<i64>,
    pub waiting_seconds: Option<i64>,
    pub interruptions: Option<i64>,
    pub tested: Option<Tested>,
    pub loops: Option<i64>,
    /// Where the search found its words, as runs of text, `hit` marking the words.
    pub snippet: Option<Vec<SnippetPart>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnippetPart {
    pub text: String,
    pub hit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Listing {
    pub total: u64,
    pub page: u64,
    pub pages: u64,
    pub per_page: u64,
    pub sessions: Vec<Row>,
}

/// The sessions the filters match among those the person may see, one page of them.
pub async fn list(visible: &mut Visible, filters: &SessionFilters) -> laravel::Result<Listing> {
    let matching = matching(visible, filters).await?;
    let total = matching.clone().count().await?;
    let pages = total.div_ceil(PAGE_SIZE).max(1);
    let page = filters.page().min(pages);
    let sessions = sorted(matching, filters).for_page(page, PAGE_SIZE).get().await?;

    Ok(Listing {
        total,
        page,
        pages,
        per_page: PAGE_SIZE,
        sessions: rows(visible, sessions, filters).await?,
    })
}

/// Every session the filters match, up to [`EXPORT_LIMIT`], in the list's order.
pub async fn all_matching(visible: &mut Visible, filters: &SessionFilters) -> laravel::Result<Vec<AgentSession>> {
    let matching = matching(visible, filters).await?;

    sorted(matching, filters).limit(EXPORT_LIMIT).get().await
}

/// A turn that built the cache again (#524): when, how large the context was, how much of it was
/// written to the cache, and how long after the turn before.
#[derive(Debug, Clone, Serialize)]
pub struct Rebuild {
    pub at: Option<Timestamp>,
    pub context_tokens: i64,
    pub cache_write_tokens: i64,
    pub seconds_since_previous: Option<i64>,
}

impl From<AgentSessionRebuild> for Rebuild {
    fn from(rebuild: AgentSessionRebuild) -> Self {
        Self {
            at: rebuild.at,
            context_tokens: rebuild.context_tokens,
            cache_write_tokens: rebuild.cache_write_tokens,
            seconds_since_previous: rebuild.seconds_since_previous,
        }
    }
}

/// A rebuild in the Statistics page's list, with its session and Box.
#[derive(Debug, Clone, Serialize)]
pub struct RebuildRow {
    #[serde(flatten)]
    pub rebuild: Rebuild,
    pub session_id: u64,
    pub href: String,
    pub agent: Agent,
    pub title: Option<String>,
    pub box_id: Option<BoxId>,
    pub machine: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Rebuilds {
    pub total: u64,
    /// The newest [`REBUILDS_SHOWN`].
    pub rebuilds: Vec<RebuildRow>,
}

/// The rebuilds of the sessions the filters match among those the person may see, newest first.
pub async fn rebuilds(visible: &mut Visible, filters: &SessionFilters) -> laravel::Result<Rebuilds> {
    let sessions = matching(visible, filters).await?.select_column(AgentSession::id);
    let query = AgentSessionRebuild::query().filter(AgentSessionRebuild::agent_session_id.is_in(sessions));
    let total = query.clone().count().await?;
    let found = query
        .order_by(AgentSessionRebuild::at.desc())
        .order_by(AgentSessionRebuild::id.desc())
        .limit(REBUILDS_SHOWN)
        .get()
        .await?;
    let sessions: HashMap<u64, AgentSession> = AgentSession::query()
        .filter(AgentSession::id.is_in(found.iter().map(|rebuild| rebuild.agent_session_id).collect::<Vec<_>>()))
        .get()
        .await?
        .into_iter()
        .map(|session| (session.id, session))
        .collect();

    let mut rows = Vec::with_capacity(found.len());
    for rebuild in found {
        let Some(session) = sessions.get(&rebuild.agent_session_id) else {
            continue;
        };
        let known = visible.redactor(session.archive_id).await?;
        rows.push(RebuildRow {
            session_id: session.id,
            href: format!("/stats/sessions/{}", session.id),
            agent: session.agent,
            title: shown_title(session, known),
            box_id: session.box_id.map(BoxId),
            machine: session.machine.clone(),
            rebuild: rebuild.into(),
        });
    }

    Ok(Rebuilds { total, rebuilds: rows })
}

/// A session's rebuilds, oldest first.
pub async fn rebuilds_of(session: &AgentSession) -> laravel::Result<Vec<Rebuild>> {
    Ok(AgentSessionRebuild::query()
        .filter(AgentSessionRebuild::agent_session_id.eq(session.id))
        .order_by(AgentSessionRebuild::at.asc())
        .order_by(AgentSessionRebuild::id.asc())
        .get()
        .await?
        .into_iter()
        .map(Rebuild::from)
        .collect())
}

type SessionQuery = db::Builder<AgentSession>;

/// A session of a capture set aside is listed once: not when another archive of its Box, such as
/// the Box's capture now, has it too.
fn listed_once(query: SessionQuery) -> SessionQuery {
    query.filter(db::raw!(
        "NOT EXISTS (SELECT 1 FROM archives aside \
         JOIN archives other ON other.box_id = aside.box_id AND other.unreadable IS NULL \
         JOIN agent_sessions twin ON twin.archive_id = other.id \
         WHERE aside.id = agent_sessions.archive_id AND aside.unreadable IS NOT NULL \
         AND twin.agent = agent_sessions.agent AND twin.session_key = agent_sessions.session_key)"
    ))
}

/// The sessions of these archives, each once: what a total counts.
pub fn sessions_of(archive_ids: &[u64]) -> SessionQuery {
    listed_once(AgentSession::query().filter(AgentSession::archive_id.is_in(archive_ids)))
}

async fn matching(visible: &Visible, filters: &SessionFilters) -> laravel::Result<SessionQuery> {
    let mut query = sessions_of(&visible.archive_ids());
    let text = SessionFilters::text;
    let number = SessionFilters::number::<i64>;

    if let Some((owner, repo)) = text(&filters.repo).and_then(|repo| repo.split_once('/')) {
        let (owner, repo) = (owner.trim().to_lowercase(), repo.trim().to_lowercase());
        query = query.filter(db::raw!("(lower(owner) = {owner} AND lower(repo) = {repo})"));
    }
    if let Some(reference) = text(&filters.box_ref) {
        query = match reference.parse::<BoxId>() {
            Ok(BoxId(id)) => query.filter(AgentSession::box_id.eq(id)),
            Err(()) => query.filter(AgentSession::machine.eq(reference)),
        };
    }
    if let Some(target) = text(&filters.target) {
        let lower = target.to_lowercase();
        let digits: String = lower.chars().filter(char::is_ascii_digit).collect();
        match digits.parse::<u64>() {
            Ok(number) => {
                query = query.filter(AgentSession::target_number.eq(number));
                if lower.starts_with("pull") || lower.starts_with("pr") {
                    query = query.filter(AgentSession::target_kind.eq("pull"));
                } else if lower.starts_with("issue") {
                    query = query.filter(AgentSession::target_kind.eq("issues"));
                }
            }
            Err(_) => query = query.filter(AgentSession::id.eq(0_u64)),
        }
    }
    if let Some(login) = text(&filters.launcher) {
        let launcher = User::first_where(User::login.eq(login)).await?;
        query = query.filter(AgentSession::user_id.eq(launcher.map_or(0, |user| user.id)));
    }
    if let Some(agent) = text(&filters.agent).and_then(Agent::named) {
        query = query.filter(AgentSession::agent.eq(agent));
    }
    if let Some(model) = text(&filters.model) {
        query = query.filter(AgentSession::models.contains(model));
    }
    if let Some(from) = SessionFilters::day(&filters.from, 0) {
        query = query.filter(AgentSession::started_at.ge(from));
    }
    if let Some(to) = SessionFilters::day(&filters.to, 1) {
        query = query.filter(AgentSession::started_at.lt(to));
    }
    if let Some(minutes) = number(&filters.min_duration) {
        query = query.filter(AgentSession::duration_seconds.ge(minutes * 60));
    }
    if let Some(minutes) = number(&filters.max_duration) {
        query = query.filter(AgentSession::duration_seconds.le(minutes * 60));
    }
    if let Some(tokens) = number(&filters.min_tokens) {
        query = query.filter(db::raw!("(input_tokens + output_tokens) >= {tokens}"));
    }
    if let Some(tokens) = number(&filters.max_tokens) {
        query = query.filter(db::raw!("(input_tokens + output_tokens) <= {tokens}"));
    }
    if let Some(cost) = SessionFilters::number::<f64>(&filters.min_cost) {
        query = query.filter(AgentSession::cost_usd.ge(cost));
    }
    if let Some(cost) = SessionFilters::number::<f64>(&filters.max_cost) {
        query = query.filter(AgentSession::cost_usd.le(cost));
    }
    if let Some(tokens) = number(&filters.min_peak_context) {
        query = query.filter(AgentSession::peak_context_tokens.ge(tokens));
    }
    if let Some(share) = SessionFilters::number::<f64>(&filters.min_over_200k_share) {
        query = query.filter(AgentSession::over_200k_share.ge(share));
    }
    query = match text(&filters.outcome) {
        Some("commit") => query.filter(AgentSession::commits.gt(0)),
        Some("pushed") => query.filter(AgentSession::pushed_branch.eq(true)),
        Some("pull") => query.filter(AgentSession::pull_opened.eq(true)),
        Some("merged") => query.filter(AgentSession::pull_merged.eq(true)),
        Some("none") => query.filter(
            AgentSession::commits.eq(0)
                & AgentSession::pushed_branch.eq(false)
                & AgentSession::pull_opened.eq(false)
                & AgentSession::pull_merged.eq(false),
        ),
        _ => query,
    };
    query = match text(&filters.errors) {
        Some("yes") => query.filter(db::raw!("(tool_errors + errors) > 0")),
        Some("no") => query.filter(db::raw!("(tool_errors + errors) = 0")),
        _ => query,
    };
    query = match text(&filters.rating) {
        Some("rated") => query.filter(AgentSession::rating.is_not_null()),
        Some("unrated") => query.filter(AgentSession::rating.is_null()),
        Some(stars) => match stars.parse::<i64>() {
            Ok(stars) if (1..=5).contains(&stars) => query.filter(AgentSession::rating.eq(stars)),
            _ => query,
        },
        None => query,
    };
    query = match text(&filters.verdict) {
        Some("evaluated") => query.filter(AgentSession::evaluated_at.is_not_null()),
        Some("unevaluated") => query.filter(AgentSession::evaluated_at.is_null()),
        Some(word) => match Verdict::named(word) {
            Some(verdict) => query.filter(AgentSession::verdict.eq(verdict)),
            None => query,
        },
        None => query,
    };
    query = match text(&filters.via) {
        Some("t3") => query.filter(AgentSession::via.eq(Via::T3)),
        Some("direct") => query.filter(AgentSession::via.eq(Via::Direct)),
        _ => query,
    };
    query = match text(&filters.effort) {
        Some("unknown") => query.filter(AgentSession::effort.is_null()),
        Some(word) => query.filter(db::raw!("lower(effort) = lower({word})")),
        None => query,
    };
    query = match text(&filters.tested) {
        Some("passed") => query.filter(AgentSession::tested.eq(Tested::Passed)),
        Some("failed") => query.filter(AgentSession::tested.eq(Tested::Failed)),
        Some("ran") => query.filter(AgentSession::tested.eq(Tested::Ran)),
        Some("not_run") => query.filter(AgentSession::tested.eq(Tested::NotRun)),
        Some("unknown") => query.filter(AgentSession::tested.is_null()),
        _ => query,
    };
    query = match text(&filters.loops) {
        Some("yes") => query.filter(AgentSession::loops.gt(0)),
        Some("no") => query.filter(AgentSession::loops.eq(0)),
        _ => query,
    };
    if let Some(search) = filters.search() {
        // An archive whose stored prompts may hold a value the Kitchen learned since they were
        // stored is out of the search until the index read it again (`index::mark_stale`).
        query = query.filter(db::raw!(
            "id IN (SELECT agent_session_id FROM agent_session_prompts WHERE id IN \
             (SELECT rowid FROM agent_session_prompts_fts WHERE agent_session_prompts_fts MATCH {search})) \
             AND archive_id NOT IN (SELECT id FROM archives WHERE redaction_stale > 0)"
        ));
    }

    Ok(query)
}

fn sorted(query: SessionQuery, filters: &SessionFilters) -> SessionQuery {
    let ascending = filters.ascending();
    let order = |query: SessionQuery, expression: db::Raw| match ascending {
        true => query.order_by(expression),
        false => query.order_by(expression.desc()),
    };
    let query = match filters.sort() {
        "duration" => order(query, db::raw!("duration_seconds")),
        "tokens" => order(query, db::raw!("(input_tokens + output_tokens)")),
        "cost" => order(query, db::raw!("coalesce(cost_usd, -1)")),
        "prompts" => order(query, db::raw!("prompts")),
        "tool_calls" => order(query, db::raw!("tool_calls")),
        "errors" => order(query, db::raw!("(tool_errors + errors)")),
        "rating" => order(query, db::raw!("coalesce(rating, 0)")),
        "box" => order(query, db::raw!("coalesce(box_id, 0)")),
        "peak_context" => order(query, db::raw!("peak_context_tokens")),
        "over_200k_share" => order(query, db::raw!("coalesce(over_200k_share, -1)")),
        _ => order(query, db::raw!("coalesce(started_at, indexed_at)")),
    };

    query.order_by(AgentSession::id.desc())
}

/// The rows of a page, with the launchers' logins and, for a search, where it found its words.
pub async fn rows(
    visible: &mut Visible,
    sessions: Vec<AgentSession>,
    filters: &SessionFilters,
) -> laravel::Result<Vec<Row>> {
    let launchers: HashMap<u64, String> = User::query()
        .filter(User::id.is_in(sessions.iter().map(|session| session.user_id).collect::<Vec<_>>()))
        .get()
        .await?
        .into_iter()
        .map(|user| (user.id, user.login))
        .collect();
    let words = filters.search_words();
    let mut found = match filters.search() {
        Some(search) => {
            // A window is cut wider by the longest value any of these sessions' redactors knows,
            // so no cut splits a value the redactor must find whole.
            let mut margin = 0;
            for session in &sessions {
                margin = margin.max(visible.redactor(session.archive_id).await?.longest());
            }
            found_prompts(&search, words.first().copied().unwrap_or_default(), &sessions, margin).await?
        }
        None => HashMap::new(),
    };

    let mut rows = Vec::with_capacity(sessions.len());
    for session in sessions {
        let live = matches!(visible.source(session.archive_id), Some(Source::Live(_)));
        let known = visible.redactor(session.archive_id).await?;
        // Redacted before the hits are marked: a mark inside a value would hide it from the
        // redactor.
        let snippet = found.remove(&session.id).map(|window| window.shown(known, &words));
        rows.push(Row {
            id: session.id,
            href: format!("/stats/sessions/{}", session.id),
            agent: session.agent,
            title: shown_title(&session, known),
            box_id: session.box_id.map(BoxId),
            machine: session.machine.clone(),
            repository: format!("{}/{}", session.owner, session.repo),
            target_kind: session.target_kind.clone(),
            target_number: session.target_number,
            launcher: launchers.get(&session.user_id).cloned(),
            models: session.model_names(),
            subagent: session.parent_key.is_some(),
            live,
            started_at: session.started_at,
            ended_at: session.ended_at,
            duration_seconds: session.duration_seconds,
            prompts: session.prompts,
            tool_calls: session.tool_calls,
            tool_errors: session.tool_errors,
            retries: session.retries,
            input_tokens: session.input_tokens,
            output_tokens: session.output_tokens,
            cost_usd: session.cost_usd,
            errors: session.errors,
            commits: session.commits,
            pushed_branch: session.pushed_branch,
            pull_opened: session.pull_opened,
            pull_merged: session.pull_merged,
            first_commit_seconds: session.first_commit_seconds,
            pull_seconds: session.pull_seconds,
            rating: session.rating,
            verdict: session.verdict,
            turns: session.turns,
            context_tokens: session.context_tokens,
            peak_context_tokens: session.peak_context_tokens,
            cache_read_tokens: session.cache_read_tokens,
            cache_write_tokens: session.cache_write_tokens,
            rebuilds: session.rebuilds,
            last_turn_cost_usd: session.last_turn_cost_usd,
            turn_cost_usd: session.turn_cost_usd,
            over_200k_share: session.over_200k_share,
            via: session.via,
            effort: session.effort.as_deref().map(|word| known.text(word)),
            permission_mode: session.permission_mode.as_deref().map(|word| known.text(word)),
            plan_mode: session.plan_mode,
            cli_version: session.cli_version.as_deref().map(|word| known.text(word)),
            model_seconds: session.model_seconds,
            tool_seconds: session.tool_seconds,
            waiting_seconds: session.waiting_seconds,
            interruptions: session.interruptions,
            tested: session.tested,
            loops: session.loops,
            snippet,
        });
    }

    Ok(rows)
}

#[derive(db::FromRow)]
struct Found {
    agent_session_id: i64,
    /// The prompt's characters from `start` (1-based), at most what the window needs.
    text: String,
    start: i64,
    /// Where the part shown starts in the prompt, in characters (1-based).
    core: i64,
}

/// A window of a prompt the search found, cut wider than it is shown by a margin on each side
/// where it is cut from a longer prompt.
struct Window {
    text: String,
    /// The bytes of `text` that are shown.
    core: std::ops::Range<usize>,
    /// The part shown starts after the prompt's start.
    cut: bool,
}

impl Window {
    fn of(found: Found) -> Self {
        let lead = usize::try_from(found.core - found.start).unwrap_or(0);
        let byte = |at: usize| {
            found
                .text
                .char_indices()
                .nth(at)
                .map_or(found.text.len(), |(byte, _)| byte)
        };

        Self {
            core: byte(lead)..byte(lead + CORE_CHARS),
            cut: found.core > 1,
            text: found.text,
        }
    }

    /// The window as it is shown: redacted with what the Kitchen knows now, then its words
    /// marked. A window cut after the prompt's start starts with `…`.
    fn shown(&self, known: &Redactor, words: &[&str]) -> Vec<SnippetPart> {
        let mut parts = snippet(&known.text_within(&self.text, self.core.clone()), words);
        if self.cut {
            match parts.first_mut() {
                Some(first) if !first.hit && first.text.starts_with('…') => {}
                Some(first) if !first.hit => first.text.insert(0, '…'),
                _ => parts.insert(
                    0,
                    SnippetPart {
                        text: "…".to_owned(),
                        hit: false,
                    },
                ),
            }
        }

        parts
    }
}

/// The first prompt of each session in which the search found its words, as a window around
/// where `word` first stands in it: never the whole prompt, which can be long.
async fn found_prompts(
    search: &str,
    word: &str,
    sessions: &[AgentSession],
    margin: usize,
) -> laravel::Result<HashMap<u64, Window>> {
    let ids: Vec<i64> = sessions.iter().map(|session| session.id as i64).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let word = word.to_lowercase();
    let before = SNIPPET_BEFORE as i64;
    let core_chars = CORE_CHARS as i64;
    let margin = i64::try_from(margin).unwrap_or(i64::MAX / 4);
    let found = db::query!(
        "SELECT agent_session_id, substr(text, start, core - start + {core_chars} + {margin}) AS text, \
                start, core \
         FROM (SELECT agent_session_id, ordinal, text, core, max(1, core - {margin}) AS start \
               FROM (SELECT p.agent_session_id AS agent_session_id, p.ordinal AS ordinal, p.text AS text, \
                            max(1, instr(lower(p.text), {word}) - {before}) AS core \
                     FROM agent_session_prompts_fts \
                     JOIN agent_session_prompts p ON p.id = agent_session_prompts_fts.rowid \
                     WHERE agent_session_prompts_fts MATCH {search} AND p.agent_session_id IN ({...ids}))) \
         ORDER BY agent_session_id, ordinal"
    )
    .select_as::<Found>()
    .await?;

    let mut first = HashMap::new();
    for found in found {
        let session = found.agent_session_id as u64;
        first.entry(session).or_insert_with(|| Window::of(found));
    }

    Ok(first)
}

/// Where in a redacted prompt the search's words stand, as runs of text and hits: a window of
/// the prompt around the first hit, each word marked where it stands as a whole word, in any
/// case. A word only inside a redacted value is found nowhere, and the window starts at the
/// prompt's start.
fn snippet(text: &str, words: &[&str]) -> Vec<SnippetPart> {
    let chars: Vec<char> = text.chars().collect();
    let words: Vec<Vec<char>> = words
        .iter()
        .map(|word| word.chars().map(lower).collect::<Vec<char>>())
        .filter(|word| !word.is_empty())
        .collect();
    let stands_at = |at: usize, word: &[char]| {
        let end = at + word.len();
        end <= chars.len()
            && chars[at..end].iter().map(|c| lower(*c)).eq(word.iter().copied())
            && (at == 0 || !chars[at - 1].is_alphanumeric())
            && chars.get(end).is_none_or(|next| !next.is_alphanumeric())
    };
    let hit_at = |at: usize| words.iter().find(|word| stands_at(at, word)).map(Vec::len);
    let first = (0..chars.len()).find(|&at| hit_at(at).is_some()).unwrap_or(0);
    let start = first.saturating_sub(SNIPPET_BEFORE);
    let end = (start + SNIPPET_CHARS).min(chars.len());

    let mut parts: Vec<SnippetPart> = Vec::new();
    let mut push = |text: String, hit: bool| match parts.last_mut() {
        Some(last) if last.hit == hit => last.text.push_str(&text),
        _ => parts.push(SnippetPart { text, hit }),
    };
    if start > 0 {
        push("…".to_owned(), false);
    }
    let mut at = start;
    while at < end {
        match hit_at(at).filter(|len| at + len <= end) {
            Some(len) => {
                push(chars[at..at + len].iter().collect(), true);
                at += len;
            }
            None => {
                push(chars[at].to_string(), false);
                at += 1;
            }
        }
    }
    if end < chars.len() {
        push("…".to_owned(), false);
    }

    parts
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// A session the person may open, with where its archive comes from and what they may do with
/// it, by the rule of its Box or archive: the Box's (`boxes::access`, `can_see`) while it
/// exists, else its archive's (`archives::readable`). Anything else is a `404`.
pub async fn open(source: GitHubSource<'_>, user: &User, id: u64) -> laravel::Result<(AgentSession, Source, Access)> {
    let session = AgentSession::find(id).await?.or_abort(404)?;
    let archive = Archive::find(session.archive_id).await?.or_abort(404)?;
    let (source, access) = open_archive(source, user, archive).await?;

    Ok((session, source, access))
}

/// An archive or capture whose sessions the person may open, by the rule of [`open`].
pub async fn open_archive(
    source: GitHubSource<'_>,
    user: &User,
    archive: Archive,
) -> laravel::Result<(Source, Access)> {
    if archive.deleted_at.is_some() {
        let (archive, access) = crate::actions::archives::readable(source, user, archive.id).await?;
        return Ok((Source::Archived(archive), access));
    }

    let record = match archive.box_id {
        Some(box_id) => BoxRecord::find(box_id).await?,
        None if archive.unreadable.is_none() => {
            BoxRecord::first_where(BoxRecord::machine.eq(archive.machine.as_str())).await?
        }
        None => None,
    }
    .or_abort(404)?;
    let target = record.target().map_err(|_| laravel::abort(404))?;
    let access = boxes::access(source, user, record.user_id, record.audience(), target.repository()).await?;
    if !access.can_see() {
        return Err(laravel::abort(404));
    }

    Ok((Source::Live(record), access))
}

/// The sessions of one archive the list shows, oldest first: a capture set aside lists only
/// those no other row of its Box has, as [`list`] does.
pub async fn of_archive(archive_id: u64) -> laravel::Result<Vec<AgentSession>> {
    listed_once(AgentSession::query().filter(AgentSession::archive_id.eq(archive_id)))
        .order_by(db::raw!("coalesce(started_at, indexed_at)"))
        .order_by(AgentSession::id.asc())
        .get()
        .await
}

/// The `Redactor` of an opened session's archive. A capture set aside without a Box ID cannot
/// tell what its Box was given, so its session is not shown: a `403`, whose message a page
/// shows, says so.
pub async fn redactor_of(source: &Source) -> laravel::Result<Redactor> {
    match source {
        Source::Live(record) => Redactor::of_box(record).await,
        Source::Archived(archive) if archive.unreadable.is_some() && archive.box_id.is_none() => {
            Err(laravel::abort_with(
                403,
                "This session's capture was set aside without its Box, so the Kitchen does not know what its Box was given to hide: it cannot be read.",
            ))
        }
        Source::Archived(archive) => Redactor::of_archive(archive).await,
    }
}

/// A session's prompts in order, redacted again.
pub async fn prompts(session: &AgentSession, known: &Redactor) -> laravel::Result<Vec<Prompt>> {
    Ok(AgentSessionPrompt::query()
        .filter(AgentSessionPrompt::agent_session_id.eq(session.id))
        .order_by(AgentSessionPrompt::ordinal.asc())
        .get()
        .await?
        .into_iter()
        .map(|prompt| Prompt {
            at: prompt.at,
            text: known.text(&prompt.text),
        })
        .collect())
}

#[derive(Debug, Clone, Serialize)]
pub struct Prompt {
    pub at: Option<Timestamp>,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(text: &str, hit: bool) -> SnippetPart {
        SnippetPart { text: text.into(), hit }
    }

    #[test]
    fn a_snippet_marks_whole_words_in_any_case() {
        assert_eq!(
            snippet("Fix the Archive page and test the latest archive", &["archive", "TEST"]),
            [
                part("Fix the ", false),
                part("Archive", true),
                part(" page and ", false),
                part("test", true),
                part(" the latest ", false),
                part("archive", true),
            ]
        );
    }

    #[test]
    fn a_snippet_is_a_window_around_the_first_hit() {
        let text = format!("{} needle {}", "a".repeat(100), "b".repeat(300));
        let parts = snippet(&text, &["needle"]);

        assert_eq!(parts[0].text, format!("…{} ", "a".repeat(SNIPPET_BEFORE - 1)));
        assert_eq!(parts[1], part("needle", true));
        assert!(parts[2].text.ends_with('…'));
    }

    #[test]
    fn a_word_only_inside_a_redacted_value_marks_nothing() {
        assert_eq!(
            snippet("Deploy with [secret] today", &["shape"]),
            [part("Deploy with [secret] today", false)]
        );
    }

    #[test]
    fn a_search_quotes_each_word() {
        let filters = SessionFilters {
            q: Some(" fix \"the  archive ".into()),
            ..SessionFilters::default()
        };

        assert_eq!(filters.search().as_deref(), Some(r#""fix" """the" "archive""#));
        assert_eq!(SessionFilters::default().search(), None);
    }
}
