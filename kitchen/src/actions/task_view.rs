//! The Statistics page's "What works?" for one person: the sessions and outcomes they may see, as
//! `task_stats` counts them.
//!
//! Who sees what follows `stats_view::overview`. A person's numbers come from the archives of
//! [`Visible`] alone. A Kitchen admin's also count the other Boxes whose audience admits others,
//! in the [`Totals`] and only without a filter: a filter, a comparison or a list would tell what one of
//! them is. Another person's launcher-alone Box counts nowhere. Nobody's numbers are grouped by
//! person.

use std::collections::{BTreeMap, HashMap, HashSet};

use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::agent_sessions::calls::CallCount;
use crate::actions::agent_sessions::counted::{Counted, counted};
use crate::actions::agent_sessions::explorer::{self, Source, Visible};
use crate::actions::agent_sessions::{index, shown_title};
use crate::actions::archives;
use crate::actions::github::GitHubTokenNeeded;
use crate::actions::task_outcomes;
use crate::actions::task_stats::{
    self, DEFAULT_WEEKS, Dimension, FailingCall, Filters, Flag, Funnel, Group, Numbers, Size, Stage, Task, WEEKS, Week,
};
use crate::actions::visibility::Viewer;
use crate::models::{Agent, AgentSession, AgentSessionCall, Archive, BoxRecord, KitchenPolicy, PullOutcome};

/// The filters above the numbers, in the query string beside the sessions explorer's, whose names
/// they do not share: they narrow tasks, not the list of sessions.
#[laravel::query]
#[derive(Default)]
pub struct TaskQuery {
    pub weeks: Option<String>,
    pub task_repo: Option<String>,
    pub task_agent: Option<String>,
    pub task_size: Option<String>,
    pub compare: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TaskView {
    pub weeks: i64,
    pub week_choices: [i64; 3],
    pub repository: Option<String>,
    pub agent: Option<String>,
    pub size: Option<String>,
    pub compare: Dimension,
    /// What the filters can choose from.
    pub repositories: Vec<String>,
    pub agents: Vec<String>,
    pub sizes: Vec<String>,

    #[serde(flatten)]
    pub totals: Totals,
    pub comparison: Vec<Group>,
    /// The groups mix task sizes: the size with the most tasks, to compare alone.
    pub compare_size: Option<Size>,
    pub few_tasks: usize,
    pub small_lines: i64,
    pub medium_lines: i64,
    pub calls: Vec<FailingCall>,
    pub reading: Vec<Reading>,

    /// The numbers, the funnel and the weeks also count tasks of Boxes the person cannot see.
    pub counts_others: bool,
    /// GitHub did not say whether the person may read a repository, so for its tasks only the
    /// sessions' own record counts.
    pub github_failed: bool,
}

/// The numbers that name nothing. Without a filter a Kitchen admin's count every shared Box.
#[derive(Debug, Serialize)]
pub struct Totals {
    pub numbers: Numbers,
    pub funnel: Funnel,
    pub trend: Vec<Week>,
    /// Sessions in the range of Boxes launched for a whole repository: in no number here.
    pub repository_sessions: usize,
    /// Archives and captures the index has not read as it reads them now, of `archives`. What they
    /// hold is missing or unknown in the numbers.
    pub unread: u64,
    pub archives: usize,
}

/// A session worth reading, with the rules that say so.
#[derive(Debug, Serialize)]
pub struct Reading {
    pub id: u64,
    pub href: String,
    pub title: Option<String>,
    pub agent: Agent,
    pub repository: String,
    pub target_kind: String,
    pub target_number: Option<u64>,
    /// How far its task came.
    pub stage: Stage,
    pub started_at: Option<Timestamp>,
    pub flags: Vec<Flag>,
}

pub async fn of(viewer: &mut Viewer<'_>, visible: &mut Visible, query: &TaskQuery) -> laravel::Result<TaskView> {
    let now = Timestamp::from(laravel::now());
    let chosen = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let weeks = chosen(&query.weeks)
        .and_then(|weeks| weeks.parse().ok())
        .filter(|weeks| WEEKS.contains(weeks))
        .unwrap_or(DEFAULT_WEEKS);
    let compare = Dimension::named(query.compare.as_deref());
    let from = task_stats::range_start(weeks, now);

    let filters = Filters {
        repository: chosen(&query.task_repo),
        agent: chosen(&query.task_agent),
        size: chosen(&query.task_size),
    };
    // Everything that names or lists something, and every filtered number, comes from what the person
    // sees. Only the totals without a filter also have what an admin does not see.
    let archive_ids = visible.archive_ids();
    let sessions = counted(rows(&archive_ids, from).await?);
    let in_range = |session: &Counted| task_stats::started(session).is_some_and(|at| at >= from);
    let mut repositories: BTreeMap<String, String> = BTreeMap::new();
    for session in sessions.iter().filter(|session| in_range(session)) {
        let name = format!("{}/{}", session.session.owner, session.session.repo);
        repositories.entry(name.to_lowercase()).or_insert(name);
    }
    let pulls = task_outcomes::of_repositories(&sessions.iter().map(repository_of).collect()).await?;
    let (readable, github_failed) = readable(viewer, visible, &sessions, &pulls).await?;
    let repository_sessions = repository_sessions(&sessions, from, filters.repository.as_deref());
    let every = tasks_of(sessions, &archive_ids, &readable, &readable, from).await?;
    let tasks: Vec<&Task> = every.iter().filter(|task| filters.admits(task)).collect();

    let filtered = filters.repository.is_some() || filters.agent.is_some() || filters.size.is_some();
    let others = match !filtered && viewer.user.can(KitchenPolicy::administer, ()).await? {
        true => counted_for_an_admin(visible).await?,
        false => Vec::new(),
    };
    let totals = if others.is_empty() {
        Totals::of(&tasks, weeks, now, repository_sessions, &archive_ids).await?
    } else {
        let all_ids: Vec<u64> = archive_ids.iter().chain(&others).copied().collect();
        let sessions = counted(rows(&all_ids, from).await?);
        let mut known = readable.clone();
        known.extend(
            sessions
                .iter()
                .filter(|session| visible.source(session.session.archive_id).is_none())
                .map(repository_of),
        );
        let repository_sessions = self::repository_sessions(&sessions, from, None);
        let all = tasks_of(sessions, &all_ids, &known, &readable, from).await?;
        Totals::of(
            &all.iter().collect::<Vec<_>>(),
            weeks,
            now,
            repository_sessions,
            &all_ids,
        )
        .await?
    };

    let every: Vec<&Task> = every.iter().collect();
    let words = |by| {
        task_stats::compare(&every, by)
            .into_iter()
            .map(|group| group.label)
            .collect()
    };
    let compare_size = (filters.size.is_none() && compare != Dimension::Size)
        .then(|| mixed_sizes(&tasks))
        .flatten();
    let shown: Vec<(&Task, &Counted)> = tasks
        .iter()
        .flat_map(|task| task.sessions.iter().map(move |session| (*task, session)))
        .filter(|(_, session)| in_range(session))
        .collect();

    Ok(TaskView {
        weeks,
        week_choices: WEEKS,
        repositories: repositories.into_values().collect(),
        agents: words(Dimension::Agent),
        sizes: words(Dimension::Size),
        totals,
        comparison: task_stats::compare(&tasks, compare),
        compare_size,
        few_tasks: task_stats::FEW_TASKS,
        small_lines: task_stats::SMALL_LINES,
        medium_lines: task_stats::MEDIUM_LINES,
        calls: failing_calls(visible, &shown).await?,
        reading: reading(visible, &shown).await?,
        counts_others: !others.is_empty(),
        github_failed,
        repository: filters.repository,
        agent: filters.agent,
        size: filters.size,
        compare,
    })
}

impl Totals {
    async fn of(
        tasks: &[&Task],
        weeks: i64,
        now: Timestamp,
        repository_sessions: usize,
        archive_ids: &[u64],
    ) -> laravel::Result<Self> {
        Ok(Self {
            numbers: Numbers::of(tasks),
            funnel: task_stats::funnel(tasks),
            trend: task_stats::weekly(tasks, weeks, now),
            repository_sessions,
            unread: index::unread_among(archive_ids).await?,
            archives: archive_ids.len(),
        })
    }
}

/// The tasks of these sessions in the range, with the outcomes kept of `repositories`, and whether
/// their checks passed only for those of `checks_of`, the repositories the person may read: an
/// admin's totals count other repositories' merges, never their check results (ADR-0007).
async fn tasks_of(
    sessions: Vec<Counted>,
    archive_ids: &[u64],
    repositories: &HashSet<(String, String)>,
    checks_of: &HashSet<(String, String)>,
    from: Timestamp,
) -> laravel::Result<Vec<Task>> {
    let branches: HashMap<u64, String> = Archive::query()
        .filter(Archive::id.is_in(archive_ids))
        .get()
        .await?
        .into_iter()
        .map(|archive| (archive.id, archive.branch))
        .collect();
    let mut pulls = task_outcomes::of_repositories(repositories).await?;
    for pull in &mut pulls {
        if !checks_of.contains(&(pull.owner.clone(), pull.repo.clone())) {
            pull.checks_green = None;
        }
    }

    Ok(task_stats::tasks(sessions, &branches, &pulls)
        .into_iter()
        .filter(|task| task.at >= from)
        .collect())
}

/// The sessions in the range of Boxes launched for a whole repository, of `repository` alone when
/// one is chosen.
fn repository_sessions(sessions: &[Counted], from: Timestamp, repository: Option<&str>) -> usize {
    sessions
        .iter()
        .filter(|session| task_stats::started(session).is_some_and(|at| at >= from))
        .filter(|session| task_stats::TaskKey::of(session).is_none())
        .filter(|session| {
            let row = &session.session;
            repository.is_none_or(|name| format!("{}/{}", row.owner, row.repo).eq_ignore_ascii_case(name))
        })
        .count()
}

/// The archives and captures a Kitchen admin does not see and whose sessions count in their totals:
/// those of Boxes that are for more than their launcher.
async fn counted_for_an_admin(visible: &Visible) -> laravel::Result<Vec<u64>> {
    let records: HashMap<u64, BoxRecord> = BoxRecord::all()
        .await?
        .into_iter()
        .map(|record| (record.id, record))
        .collect();
    let captures = Archive::query().filter(Archive::deleted_at.is_null()).get().await?;
    let of_live = captures.into_iter().filter(|capture| {
        capture
            .box_id
            .and_then(|id| records.get(&id))
            .is_some_and(|record| record.audience().admits_others())
    });
    let of_deleted = archives::deleted()
        .await?
        .into_iter()
        .filter(|archive| archive.audience().admits_others());

    Ok(of_live
        .chain(of_deleted)
        .map(|archive| archive.id)
        .filter(|id| visible.source(*id).is_none())
        .collect())
}

/// The sessions that started since `from`, and the earlier ones of the same issues and pull
/// requests: what a task took does not start with the range.
async fn rows(archive_ids: &[u64], from: Timestamp) -> laravel::Result<Vec<AgentSession>> {
    let mut rows = explorer::sessions_of(archive_ids)
        .filter(laravel::db::raw!("coalesce(started_at, ended_at) >= {from}"))
        .order_by(AgentSession::id.asc())
        .get()
        .await?;
    let key = |row: &AgentSession| {
        (
            row.owner.to_lowercase(),
            row.repo.to_lowercase(),
            row.target_kind.clone(),
            row.target_number,
        )
    };
    let tasks: HashSet<_> = rows.iter().map(key).collect();
    let numbers: HashSet<u64> = rows.iter().filter_map(|row| row.target_number).collect();
    let earlier = explorer::sessions_of(archive_ids)
        .filter(laravel::db::raw!("coalesce(started_at, ended_at) < {from}"))
        .filter(AgentSession::target_number.is_in(numbers.into_iter().collect::<Vec<_>>()))
        .order_by(AgentSession::id.asc())
        .get()
        .await?;
    rows.extend(earlier.into_iter().filter(|row| tasks.contains(&key(row))));

    Ok(rows)
}

/// A session's repository as `(owner, name)` in lower case.
fn repository_of(session: &Counted) -> (String, String) {
    (
        session.session.owner.to_lowercase(),
        session.session.repo.to_lowercase(),
    )
}

/// The repositories of `pulls` the person may read now, and whether GitHub failed to say so of one.
/// Someone else's Box in the list shows that GitHub lets them read its repository. A repository they
/// only launched in themselves is asked about, because they may have lost it since. A missing token
/// is `GitHubTokenNeeded`, with which the page gets a new one.
async fn readable(
    viewer: &mut Viewer<'_>,
    visible: &Visible,
    sessions: &[Counted],
    pulls: &[PullOutcome],
) -> laravel::Result<(HashSet<(String, String)>, bool)> {
    let mut readable = HashSet::new();
    let mut own = HashSet::new();
    for session in sessions {
        let launcher = match visible.source(session.session.archive_id) {
            Some(Source::Live(record)) => record.user_id,
            Some(Source::Archived(archive)) => archive.user_id,
            None => continue,
        };
        match launcher == viewer.user.id {
            true => own.insert(repository_of(session)),
            false => readable.insert(repository_of(session)),
        };
    }
    let told: HashSet<(String, String)> = pulls
        .iter()
        .map(|pull| (pull.owner.clone(), pull.repo.clone()))
        .collect();
    let mut failed = false;
    for name in own {
        if readable.contains(&name) || !told.contains(&name) {
            continue;
        }
        let Ok(repository) = format!("{}/{}", name.0, name.1).parse() else {
            continue;
        };
        match viewer.can_read(&repository).await {
            Ok(true) => {
                readable.insert(name);
            }
            Ok(false) => {}
            Err(error) if error.is::<GitHubTokenNeeded>() => return Err(error),
            Err(error) => {
                tracing::warn!(%repository, %error, "GitHub did not say who may read a repository");
                failed = true;
            }
        }
    }

    Ok((readable, failed))
}

/// The size most tasks have, the smaller of two, when they do not all have it.
fn mixed_sizes(tasks: &[&Task]) -> Option<Size> {
    let mut counts: BTreeMap<Size, usize> = BTreeMap::new();
    for size in tasks.iter().filter_map(|task| task.size) {
        *counts.entry(size).or_default() += 1;
    }
    let (size, count) = counts.into_iter().rev().max_by_key(|(_, count)| *count)?;

    (count < tasks.len()).then_some(size)
}

/// The calls that fail most in the sessions a person may open. The names were redacted when they
/// were stored; an archive that may hold a value the Kitchen learned since is left out until the
/// index read it again, as in the search.
async fn failing_calls(visible: &mut Visible, shown: &[(&Task, &Counted)]) -> laravel::Result<Vec<FailingCall>> {
    let stale: HashSet<u64> = Archive::query()
        .filter(Archive::redaction_stale.gt(0))
        .pluck(Archive::id)
        .await?
        .into_iter()
        .collect();
    let of_session: HashMap<u64, &AgentSession> = shown
        .iter()
        .map(|(_, session)| (session.session.id, &session.session))
        .filter(|(_, session)| !stale.contains(&session.archive_id))
        .collect();
    let calls = AgentSessionCall::query()
        .filter(AgentSessionCall::agent_session_id.is_in(of_session.keys().copied().collect::<Vec<_>>()))
        .get()
        .await?;
    // An archive of each repository, to redact what is shown with what the Kitchen knows now.
    let mut archive_of: HashMap<String, u64> = HashMap::new();
    let mut counts = Vec::with_capacity(calls.len());
    for call in calls {
        let Some(session) = of_session.get(&call.agent_session_id) else {
            continue;
        };
        let repository = format!("{}/{}", session.owner, session.repo);
        archive_of
            .entry(repository.clone())
            .and_modify(|id| *id = (*id).max(session.archive_id))
            .or_insert(session.archive_id);
        counts.push((
            repository,
            CallCount {
                name: call.name,
                calls: call.calls,
                failures: call.failures,
            },
        ));
    }
    let mut top = task_stats::top_calls(counts);
    for call in &mut top {
        if let Some(archive) = archive_of.get(&call.repository) {
            call.name = visible.redactor(*archive).await?.text(&call.name);
        }
    }

    Ok(top)
}

async fn reading(visible: &mut Visible, shown: &[(&Task, &Counted)]) -> laravel::Result<Vec<Reading>> {
    let stages: HashMap<u64, Stage> = shown
        .iter()
        .map(|(task, session)| (session.session.id, task.stage))
        .collect();
    let mut readings = Vec::new();
    for (session, flags) in task_stats::worth_reading(shown.iter().map(|(_, session)| *session)) {
        let row = &session.session;
        let known = visible.redactor(row.archive_id).await?;
        readings.push(Reading {
            id: row.id,
            href: format!("/stats/sessions/{}", row.id),
            title: shown_title(session.titled(), known),
            agent: row.agent,
            repository: format!("{}/{}", row.owner, row.repo),
            target_kind: row.target_kind.clone(),
            target_number: row.target_number,
            stage: stages[&row.id],
            started_at: row.started_at,
            flags,
        });
    }

    Ok(readings)
}
