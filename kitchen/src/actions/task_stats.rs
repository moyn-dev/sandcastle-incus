//! What works (`docs/session-insights.md`, "Tasks"): how many tasks are merged, where the others
//! stop, and how the modes compare. Pure functions of the counted sessions and of what GitHub said
//! of the pull requests; `task_view` reads both and decides who sees what.

use std::collections::{BTreeMap, HashMap, HashSet};

use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::actions::agent_sessions::calls::{self, CallCount};
use crate::actions::agent_sessions::counted::Counted;
use crate::actions::pull_status::PullState;
use crate::actions::task_outcomes::belongs;
use crate::models::{Agent, PullOutcome, Tested, Via};

/// A pull request that changes at most this many lines is a small task.
pub const SMALL_LINES: i64 = 100;
/// One that changes more than [`SMALL_LINES`] and at most this many is a medium one.
pub const MEDIUM_LINES: i64 = 500;
/// A compared group with fewer tasks than this is marked.
pub const FEW_TASKS: usize = 15;
/// The ranges, in weeks, and the one without a choice.
pub const WEEKS: [i64; 3] = [2, 4, 8];
pub const DEFAULT_WEEKS: i64 = 8;
/// Failing calls the page lists.
pub const TOP_CALLS: usize = 10;
/// Sessions worth reading the page lists.
pub const WORTH_READING: usize = 8;

pub const UNKNOWN: &str = "unknown";
pub const MIXED: &str = "mixed";

const WEEK: SignedDuration = SignedDuration::from_hours(7 * 24);

/// An issue or a pull request of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskKey {
    /// `owner/name` in lower case.
    pub repository: String,
    /// `issues` or `pull`.
    pub kind: String,
    pub number: u64,
}

impl TaskKey {
    /// The task a session worked on. `None` for a Box launched for a whole repository.
    pub fn of(session: &Counted) -> Option<Self> {
        let row = &session.session;
        if row.target_kind == "repo" {
            return None;
        }

        Some(Self {
            repository: format!("{}/{}", row.owner, row.repo).to_ascii_lowercase(),
            kind: row.target_kind.clone(),
            number: row.target_number?,
        })
    }
}

/// How far a task came. Each stage implies the ones before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Launched,
    Committed,
    PullOpened,
    ChecksGreen,
    Merged,
}

impl Stage {
    pub const ALL: [Self; 5] = [
        Self::Launched,
        Self::Committed,
        Self::PullOpened,
        Self::ChecksGreen,
        Self::Merged,
    ];
}

/// The changed lines of a task's pull request, in three groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    Small,
    Medium,
    Large,
}

impl Size {
    pub fn of(lines: i64) -> Self {
        if lines <= SMALL_LINES {
            Self::Small
        } else if lines <= MEDIUM_LINES {
            Self::Medium
        } else {
            Self::Large
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }
}

/// A task with the sessions that worked on it.
#[derive(Debug, Clone)]
pub struct Task {
    pub key: TaskKey,
    pub sessions: Vec<Counted>,
    pub stage: Stage,
    /// GitHub said how its pull requests stand. Else the sessions' own record counts.
    pub from_github: bool,
    /// Its pull request is not merged, and nothing says whether its checks passed.
    pub checks_unknown: bool,
    pub size: Option<Size>,
    /// When its newest session started: the week it counts in.
    pub at: Timestamp,
}

/// What a task's sessions ran with, in one word.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Value {
    Known(String),
    /// The sessions differ.
    Mixed,
    Unknown,
}

impl Value {
    fn of(values: impl IntoIterator<Item = Option<String>>) -> Self {
        let mut values = values.into_iter();
        let Some(first) = values.next() else {
            return Self::Unknown;
        };
        if values.any(|value| value != first) {
            return Self::Mixed;
        }

        first.map_or(Self::Unknown, Self::Known)
    }

    fn word(&self) -> &str {
        match self {
            Self::Known(word) => word,
            Self::Mixed => MIXED,
            Self::Unknown => UNKNOWN,
        }
    }
}

/// What the modes can be compared by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Effort,
    Agent,
    Model,
    Plan,
    Permission,
    Via,
    Size,
}

impl Dimension {
    pub const ALL: [Self; 7] = [
        Self::Effort,
        Self::Agent,
        Self::Model,
        Self::Plan,
        Self::Permission,
        Self::Via,
        Self::Size,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Self::Effort => "effort",
            Self::Agent => "agent",
            Self::Model => "model",
            Self::Plan => "plan",
            Self::Permission => "permission",
            Self::Via => "via",
            Self::Size => "size",
        }
    }

    pub fn named(word: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|dimension| Some(dimension.word()) == word)
            .unwrap_or(Self::Effort)
    }
}

/// The tasks of `sessions`, by repository, kind and number. Sessions of a Box launched for a whole
/// repository are in none. `branches` has the branch each archive's Box worked on.
pub fn tasks(sessions: Vec<Counted>, branches: &HashMap<u64, String>, pulls: &[PullOutcome]) -> Vec<Task> {
    let mut by_repository: HashMap<String, Vec<&PullOutcome>> = HashMap::new();
    for pull in pulls {
        by_repository
            .entry(format!("{}/{}", pull.owner, pull.repo))
            .or_default()
            .push(pull);
    }
    let mut by_key: BTreeMap<TaskKey, Vec<Counted>> = BTreeMap::new();
    for session in sessions {
        if let Some(key) = TaskKey::of(&session) {
            by_key.entry(key).or_default().push(session);
        }
    }

    by_key
        .into_iter()
        .filter_map(|(key, sessions)| {
            let worked_on: HashSet<&str> = sessions
                .iter()
                .filter_map(|session| branches.get(&session.session.archive_id))
                .map(String::as_str)
                .collect();
            let mut made: Vec<&PullOutcome> = by_repository
                .get(&key.repository)
                .into_iter()
                .flatten()
                .copied()
                .filter(|pull| match key.kind.as_str() {
                    "pull" => pull.number == key.number,
                    _ => worked_on
                        .iter()
                        .any(|branch| belongs(pull, &key.kind, key.number, branch)),
                })
                .collect();
            made.sort_by_key(|pull| std::cmp::Reverse(pull.number));
            let at = sessions.iter().filter_map(started).max()?;
            let stage = stage(&key, &sessions, &made);

            Some(Task {
                stage,
                from_github: !made.is_empty(),
                checks_unknown: stage == Stage::PullOpened && made.iter().all(|pull| pull.checks_green.is_none()),
                size: lines(&made).map(Size::of),
                at,
                sessions,
                key,
            })
        })
        .collect()
}

/// When a session started, or its end when that is all its record has.
pub fn started(session: &Counted) -> Option<Timestamp> {
    session.session.started_at.or(session.session.ended_at)
}

/// Once GitHub said how the pull requests stand, a session's word that one was merged counts no
/// more: `gh pr merge --auto` merges nothing yet.
fn stage(key: &TaskKey, sessions: &[Counted], made: &[&PullOutcome]) -> Stage {
    let any = |did: fn(&crate::models::AgentSession) -> bool| {
        sessions
            .iter()
            .any(|session| did(&session.session) || session.thread.as_ref().is_some_and(did))
    };
    let merged = match made {
        [] => any(|row| row.pull_merged),
        made => made.iter().any(|pull| pull.state == PullState::Merged),
    };
    if merged {
        Stage::Merged
    } else if made.iter().any(|pull| pull.checks_green == Some(true)) {
        Stage::ChecksGreen
    } else if !made.is_empty() || key.kind == "pull" || any(|row| row.pull_opened) {
        Stage::PullOpened
    } else if any(|row| row.commits > 0 || row.pushed_branch) {
        Stage::Committed
    } else {
        Stage::Launched
    }
}

/// The lines the merged pull requests changed in all, else those of the newest one. `None` when
/// GitHub did not say.
fn lines(made: &[&PullOutcome]) -> Option<i64> {
    let merged: Vec<_> = made.iter().filter(|pull| pull.state == PullState::Merged).collect();
    match merged.is_empty() {
        true => made.first()?.changed_lines,
        false => merged.iter().map(|pull| pull.changed_lines).sum(),
    }
}

impl Task {
    /// The session whose agent started `session` as its own subagent, when it is one of the task's.
    fn agents_parent(&self, session: &Counted) -> Option<&Counted> {
        let row = &session.session;
        let parent = row.parent_key.as_deref().filter(|_| row.agent != Agent::T3)?;

        self.sessions.iter().find(|other| {
            other.session.archive_id == row.archive_id
                && other.session.agent == row.agent
                && other.session.session_key == parent
        })
    }

    /// The session of the T3 thread that started `session`'s thread, when it is one of the task's.
    fn threads_parent(&self, session: &Counted) -> Option<&Counted> {
        let parent = match session.session.agent {
            Agent::T3 => session.session.parent_key.as_ref(),
            _ => session.thread.as_ref()?.parent_key.as_ref(),
        }?;

        self.sessions.iter().find(|other| {
            other.session.archive_id == session.session.archive_id
                && other.session.id != session.session.id
                && other.thread_keys.contains(parent)
        })
    }

    /// The sessions a person started, that did something. A subagent often runs with another model
    /// or effort, and its session's time is its parent's tool time.
    fn own(&self) -> Vec<&Counted> {
        let own: Vec<&Counted> = self
            .sessions
            .iter()
            .filter(|session| {
                session.worked() && self.agents_parent(session).is_none() && self.threads_parent(session).is_none()
            })
            .collect();

        match own.is_empty() {
            true => self.sessions.iter().collect(),
            false => own,
        }
    }

    fn value(&self, by: Dimension) -> Value {
        let own = self.own();
        let of = |value: &dyn Fn(&Counted) -> Option<String>| Value::of(own.iter().map(|session| value(session)));
        match by {
            Dimension::Effort => of(&|session| session.effort()),
            Dimension::Agent => of(&|session| agent_label(session.session.agent).map(str::to_owned)),
            Dimension::Model => {
                let models: Vec<Option<String>> = own
                    .iter()
                    .flat_map(|session| match session.session.model_names() {
                        models if models.is_empty() => vec![None],
                        models => models.into_iter().map(Some).collect(),
                    })
                    .collect();
                Value::of(models)
            }
            Dimension::Plan => of(&|session| {
                session.plan_mode().map(|plan| {
                    match plan {
                        true => "plan first",
                        false => "default",
                    }
                    .to_owned()
                })
            }),
            Dimension::Permission => of(&permission),
            Dimension::Via => of(&|session| {
                session.via().map(|via| {
                    match via {
                        Via::T3 => "T3",
                        Via::Direct => "direct",
                    }
                    .to_owned()
                })
            }),
            Dimension::Size => self
                .size
                .map_or(Value::Unknown, |size| Value::Known(size.word().to_owned())),
        }
    }

    /// Whether tests ran after the task's last edit, as the last session that edited says.
    fn tested(&self) -> Option<Tested> {
        self.sessions
            .iter()
            .filter_map(|session| Some((session.session.ended_at, session.tested()?)))
            .max_by_key(|(ended_at, _)| *ended_at)
            .map(|(_, tested)| tested)
    }

    /// The sum over the sessions a person started. One that does not know makes the sum unknown: a
    /// part of it would pass for the whole.
    fn sum(&self, of: impl Fn(&Counted) -> Option<i64>) -> Option<i64> {
        self.own().into_iter().map(of).sum()
    }

    /// What every session of the task cost, `None` when that is not known of one of them, or when
    /// none did anything. What an agent says a session cost has its own subagents in it already, but
    /// not the sessions of T3's child threads.
    fn cost_usd(&self) -> Option<f64> {
        let costs: Vec<Option<f64>> = self
            .sessions
            .iter()
            .filter(|session| session.worked())
            .filter(|session| {
                self.agents_parent(session)
                    .is_none_or(|parent| parent.session.cost_usd.is_none())
            })
            .map(Counted::cost_usd)
            .collect();
        if costs.is_empty() {
            return None;
        }

        costs.into_iter().sum()
    }
}

/// `None` for a T3 thread whose session is not in the archive: T3 is no agent.
pub fn agent_label(agent: Agent) -> Option<&'static str> {
    match agent {
        Agent::Claude => Some("Claude Code"),
        Agent::Codex => Some("Codex"),
        Agent::Agy => Some("agy"),
        Agent::T3 => None,
    }
}

/// The permission with whose word it is: `full-access` of T3 and of an agent are not the same.
fn permission(session: &Counted) -> Option<String> {
    let word = session.permission_mode()?;
    let of_thread = session.session.agent == Agent::T3
        || session
            .thread
            .as_ref()
            .is_some_and(|thread| thread.permission_mode.is_some());
    let whose = match of_thread {
        true => "T3",
        false => agent_label(session.session.agent).unwrap_or("T3"),
    };

    Some(format!("{whose}: {word}"))
}

/// The filters above the numbers. A value nothing has leaves no task.
#[derive(Debug, Clone, Default)]
pub struct Filters {
    pub repository: Option<String>,
    /// A word of the comparison by agent.
    pub agent: Option<String>,
    pub size: Option<String>,
}

impl Filters {
    pub fn admits(&self, task: &Task) -> bool {
        let is = |wanted: &Option<String>, by: Dimension| {
            wanted
                .as_ref()
                .is_none_or(|wanted| task.value(by).word().eq_ignore_ascii_case(wanted))
        };

        self.repository
            .as_ref()
            .is_none_or(|repository| task.key.repository.eq_ignore_ascii_case(repository))
            && is(&self.agent, Dimension::Agent)
            && is(&self.size, Dimension::Size)
    }
}

/// The numbers of a set of tasks. Each average and share is over the tasks that know the value, and
/// says over how many. `None` is not available, never zero.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Numbers {
    pub tasks: usize,
    pub merged: usize,
    /// Of `tested_known`: a test ran after the last edit, and of those, it failed.
    pub tested: usize,
    pub tests_failed: usize,
    /// Of `tested`: the record does not show how the test run ended.
    pub tests_unproven: usize,
    pub tested_known: usize,
    /// All working time over the merged tasks, the time of the tasks that were not merged included.
    pub working_seconds_per_merged: Option<i64>,
    pub working_known: usize,
    pub waiting_seconds: Option<i64>,
    pub waiting_seconds_per_task: Option<i64>,
    pub waiting_known: usize,
    /// As the working time, over the tasks with a price.
    pub cost_usd_per_merged: Option<f64>,
    pub priced: usize,
    pub interruptions_per_task: Option<f64>,
    pub interruptions_known: usize,
}

impl Numbers {
    pub fn of(tasks: &[&Task]) -> Self {
        let merged = |tasks: &[&&Task]| tasks.iter().filter(|task| task.stage == Stage::Merged).count();
        let tested: Vec<Tested> = tasks.iter().filter_map(|task| task.tested()).collect();
        let known = |of: &dyn Fn(&Task) -> Option<i64>| -> (Vec<&&Task>, i64) {
            let known: Vec<(&&Task, i64)> = tasks.iter().filter_map(|task| Some((task, of(task)?))).collect();
            let sum = known.iter().map(|(_, value)| value).sum();
            (known.into_iter().map(|(task, _)| task).collect(), sum)
        };
        let (working, working_seconds) = known(&|task| task.sum(Counted::working_seconds));
        let (waiting, waiting_seconds) = known(&|task| task.sum(Counted::waiting_seconds));
        let (interrupted, interruptions) = known(&|task| task.sum(Counted::interruptions));
        let costs: Vec<(&&Task, f64)> = tasks.iter().filter_map(|task| Some((task, task.cost_usd()?))).collect();
        let cost: f64 = costs.iter().map(|(_, cost)| cost).sum();
        let priced: Vec<&&Task> = costs.into_iter().map(|(task, _)| task).collect();

        Self {
            tasks: tasks.len(),
            merged: tasks.iter().filter(|task| task.stage == Stage::Merged).count(),
            tested: tested.iter().filter(|tested| **tested != Tested::NotRun).count(),
            tests_failed: tested.iter().filter(|tested| **tested == Tested::Failed).count(),
            tests_unproven: tested.iter().filter(|tested| **tested == Tested::Ran).count(),
            tested_known: tested.len(),
            working_seconds_per_merged: ratio(working_seconds, merged(&working)),
            working_known: working.len(),
            waiting_seconds: (!waiting.is_empty()).then_some(waiting_seconds),
            waiting_seconds_per_task: ratio(waiting_seconds, waiting.len()),
            waiting_known: waiting.len(),
            cost_usd_per_merged: match merged(&priced) {
                0 => None,
                merged => Some(cost / merged as f64),
            },
            priced: priced.len(),
            interruptions_per_task: (!interrupted.is_empty()).then(|| interruptions as f64 / interrupted.len() as f64),
            interruptions_known: interrupted.len(),
        }
    }
}

fn ratio(sum: i64, count: usize) -> Option<i64> {
    let count = i64::try_from(count).ok().filter(|count| *count > 0)?;

    Some(sum / count)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StageCount {
    pub stage: Stage,
    /// Tasks that reached it.
    pub tasks: usize,
}

/// Where the tasks stop, and who says so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Funnel {
    pub stages: Vec<StageCount>,
    /// Tasks whose pull request GitHub told the Kitchen about.
    pub from_github: usize,
    /// Tasks with a pull request that only their sessions tell about.
    pub from_sessions: usize,
    /// Open or closed pull requests whose checks nobody told about: they may be green.
    pub checks_unknown: usize,
}

pub fn funnel(tasks: &[&Task]) -> Funnel {
    let count = |is: &dyn Fn(&Task) -> bool| tasks.iter().filter(|task| is(task)).count();

    Funnel {
        stages: Stage::ALL
            .into_iter()
            .map(|stage| StageCount {
                stage,
                tasks: count(&|task| task.stage >= stage),
            })
            .collect(),
        from_github: count(&|task| task.from_github),
        from_sessions: count(&|task| !task.from_github && task.stage >= Stage::PullOpened),
        checks_unknown: count(&|task| task.checks_unknown),
    }
}

/// Seven days, by the tasks whose newest session started in them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Week {
    pub from: Timestamp,
    pub tasks: usize,
    pub merged: usize,
}

/// The last `weeks` weeks up to `now`, oldest first.
pub fn weekly(tasks: &[&Task], weeks: i64, now: Timestamp) -> Vec<Week> {
    (0..weeks)
        .rev()
        .map(|ago| {
            let from = now - WEEK * i32::try_from(ago + 1).unwrap_or(1);
            let to = from + WEEK;
            let of_week: Vec<_> = tasks
                .iter()
                // The newest week has what is stamped a moment after `now` too.
                .filter(|task| task.at >= from && (task.at < to || ago == 0))
                .collect();

            Week {
                from,
                tasks: of_week.len(),
                merged: of_week.iter().filter(|task| task.stage == Stage::Merged).count(),
            }
        })
        .collect()
}

/// The start of a range of `weeks`.
pub fn range_start(weeks: i64, now: Timestamp) -> Timestamp {
    now - WEEK * i32::try_from(weeks).unwrap_or(1)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub label: String,
    /// `mixed` and `unknown` are no value to compare with.
    pub is_value: bool,
    /// Fewer than [`FEW_TASKS`].
    pub few: bool,
    #[serde(flatten)]
    pub numbers: Numbers,
}

/// The tasks by what they ran with: each value, then `mixed`, then `unknown`.
pub fn compare(tasks: &[&Task], by: Dimension) -> Vec<Group> {
    let mut groups: BTreeMap<Value, Vec<&Task>> = BTreeMap::new();
    for task in tasks {
        groups.entry(task.value(by)).or_default().push(task);
    }
    let mut groups: Vec<(Value, Vec<&Task>)> = groups.into_iter().collect();
    // Stable, so that equals stay in the order of `Value`: known words, mixed, unknown.
    groups.sort_by_key(|(value, tasks)| match value {
        Value::Known(word) => (0, rank(by, word), std::cmp::Reverse(tasks.len())),
        Value::Mixed => (1, 0, std::cmp::Reverse(0)),
        Value::Unknown => (2, 0, std::cmp::Reverse(0)),
    });

    groups
        .into_iter()
        .map(|(value, tasks)| Group {
            label: value.word().to_owned(),
            is_value: matches!(value, Value::Known(_)),
            few: tasks.len() < FEW_TASKS,
            numbers: Numbers::of(&tasks),
        })
        .collect()
}

/// Values that have an order of their own come in it; the others by their number of tasks.
fn rank(by: Dimension, word: &str) -> usize {
    let order: &[&str] = match by {
        Dimension::Effort => &["minimal", "low", "medium", "high", "xhigh", "max"],
        Dimension::Size => &["small", "medium", "large"],
        _ => &[],
    };

    order.iter().position(|known| *known == word).unwrap_or(order.len())
}

/// A call that fails often in a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailingCall {
    pub repository: String,
    pub name: String,
    pub calls: i64,
    pub failures: i64,
}

/// The calls that failed most, each repository's apart.
pub fn top_calls(calls: impl IntoIterator<Item = (String, CallCount)>) -> Vec<FailingCall> {
    let mut by_repository: BTreeMap<String, Vec<CallCount>> = BTreeMap::new();
    for (repository, call) in calls {
        by_repository.entry(repository).or_default().push(call);
    }
    let mut found: Vec<FailingCall> = by_repository
        .into_iter()
        .flat_map(|(repository, calls)| {
            calls::merged(calls).into_iter().map(move |call| FailingCall {
                repository: repository.clone(),
                name: call.name,
                calls: call.calls,
                failures: call.failures,
            })
        })
        .collect();
    found.retain(|call| call.failures > 0);
    found.sort_by_key(|call| std::cmp::Reverse(call.failures));
    found.truncate(TOP_CALLS);

    found
}

/// Why a session is worth reading: a rule of the insights that matched, with its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum Flag {
    Loop { times: i64 },
    UntestedFinish { tested: Tested },
    CacheRebuild { times: i64 },
}

pub fn flags(session: &Counted) -> Vec<Flag> {
    let times = |times: i64| (times > 0).then_some(times);

    [
        session.loops().and_then(times).map(|times| Flag::Loop { times }),
        session
            .tested()
            .filter(|tested| matches!(tested, Tested::Failed | Tested::NotRun))
            .map(|tested| Flag::UntestedFinish { tested }),
        times(session.session.rebuilds).map(|times| Flag::CacheRebuild { times }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The sessions most rules matched, then those with the most loops, then the newest.
pub fn worth_reading<'a>(sessions: impl IntoIterator<Item = &'a Counted>) -> Vec<(&'a Counted, Vec<Flag>)> {
    let mut found: Vec<(&Counted, Vec<Flag>)> = sessions
        .into_iter()
        .map(|session| (session, flags(session)))
        .filter(|(_, flags)| !flags.is_empty())
        .collect();
    found.sort_by_key(|(session, flags)| {
        std::cmp::Reverse((flags.len(), session.loops().unwrap_or(0), session.session.started_at))
    });
    found.truncate(WORTH_READING);

    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::agent_sessions::counted::counted;
    use crate::models::AgentSession;

    fn at(day: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + day * 86_400).unwrap()
    }

    /// A Claude Code session of `kind` `number` in archive `archive`, at high effort, that did
    /// something and knows no more.
    fn session(archive: u64, key: &str, kind: &str, number: Option<u64>) -> AgentSession {
        AgentSession {
            id: archive * 100 + u64::from(key.as_bytes()[0]),
            archive_id: archive,
            box_id: Some(archive),
            machine: format!("box-{archive}"),
            owner: "Moyn-Dev".into(),
            repo: "kitchen".into(),
            target_kind: kind.into(),
            target_number: number,
            user_id: archive,
            agent: Agent::Claude,
            session_key: key.into(),
            parent_key: None,
            title: None,
            models: r#"["claude-opus-5-5"]"#.into(),
            started_at: Some(at(0)),
            ended_at: Some(at(0)),
            duration_seconds: 0,
            prompts: 1,
            tool_calls: 1,
            tool_errors: 0,
            retries: 0,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
            errors: 0,
            commits: 0,
            pushed_branch: false,
            pull_opened: false,
            pull_merged: false,
            first_commit_seconds: None,
            pull_seconds: None,
            member: String::new(),
            rating: None,
            notes: None,
            rated_by: None,
            rated_at: None,
            evaluation: None,
            verdict: None,
            evaluated_at: None,
            indexed_at: at(0),
            turns: 0,
            context_tokens: 0,
            peak_context_tokens: 0,
            large_since_turn: None,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            rebuilds: 0,
            last_turn_cost_usd: None,
            turn_cost_usd: None,
            over_200k_share: None,
            native_key: None,
            via: None,
            effort: Some("high".into()),
            permission_mode: None,
            plan_mode: None,
            cli_version: None,
            model_seconds: None,
            tool_seconds: None,
            waiting_seconds: None,
            interruptions: None,
            tested: None,
            loops: None,
            __connection: Default::default(),
        }
    }

    fn issue(archive: u64, key: &str, number: u64) -> AgentSession {
        session(archive, key, "issues", Some(number))
    }

    fn pull(number: u64, branch: &str, state: PullState) -> PullOutcome {
        PullOutcome {
            id: number,
            owner: "moyn-dev".into(),
            repo: "kitchen".into(),
            number,
            branch: Some(branch.into()),
            head_sha: None,
            state,
            checks_green: None,
            changed_lines: None,
            merged_at: None,
            pull_updated_at: None,
            learned_at: at(0),
            __connection: Default::default(),
        }
    }

    /// The tasks of `rows`, whose Boxes work on `issues/<number>`.
    fn tasks_of(rows: Vec<AgentSession>, pulls: &[PullOutcome]) -> Vec<Task> {
        let branches = rows
            .iter()
            .filter_map(|row| Some((row.archive_id, format!("issues/{}", row.target_number?))))
            .collect();

        tasks(counted(rows), &branches, pulls)
    }

    fn numbers(tasks: &[Task]) -> Numbers {
        Numbers::of(&tasks.iter().collect::<Vec<_>>())
    }

    fn labels(tasks: &[Task], by: Dimension) -> Vec<(String, usize)> {
        compare(&tasks.iter().collect::<Vec<_>>(), by)
            .into_iter()
            .map(|group| (group.label, group.numbers.tasks))
            .collect()
    }

    #[test]
    fn two_boxes_on_one_issue_are_one_task_and_a_repositorys_box_is_none() {
        let found = tasks_of(
            vec![
                issue(1, "a", 7),
                issue(2, "a", 7),
                issue(3, "a", 8),
                session(4, "a", "pull", Some(7)),
                session(5, "a", "repo", None),
            ],
            &[],
        );

        let keys: Vec<(&str, u64, usize)> = found
            .iter()
            .map(|task| (task.key.kind.as_str(), task.key.number, task.sessions.len()))
            .collect();
        assert_eq!(keys, [("issues", 7, 2), ("issues", 8, 1), ("pull", 7, 1)]);
    }

    #[test]
    fn a_thread_and_the_session_it_runs_on_count_once() {
        let mut native = issue(1, "a", 7);
        (native.model_seconds, native.tool_seconds) = (Some(60), Some(40));
        (native.turns, native.turn_cost_usd) = (4, Some(0.5));
        native.pull_merged = true;
        let mut thread = issue(1, "t", 7);
        thread.agent = Agent::T3;
        thread.native_key = Some("a".into());
        (thread.model_seconds, thread.tool_seconds) = (Some(60), Some(40));
        thread.permission_mode = Some("full-access".into());
        thread.effort = None;

        let found = tasks_of(vec![native, thread], &[]);

        assert_eq!(found[0].sessions.len(), 1);
        let numbers = numbers(&found);
        assert_eq!(numbers.working_seconds_per_merged, Some(100));
        assert_eq!(numbers.cost_usd_per_merged, Some(2.0));
        assert_eq!(labels(&found, Dimension::Effort), [("high".into(), 1)]);
        assert_eq!(labels(&found, Dimension::Agent), [("Claude Code".into(), 1)]);
        assert_eq!(
            labels(&found, Dimension::Permission),
            [("T3: full-access".into(), 1)],
            "it is T3's word"
        );
    }

    #[test]
    fn an_unpriced_session_leaves_its_task_out_of_the_cost_and_out_of_nothing_else() {
        let priced = |archive, number, merged| {
            let mut row = issue(archive, "a", number);
            (row.turns, row.turn_cost_usd) = (2, Some(1.5));
            (row.model_seconds, row.tool_seconds) = (Some(10), Some(0));
            row.pull_merged = merged;
            row
        };
        let mut unpriced = priced(3, 9, true);
        unpriced.models = r#"["gpt-5.5"]"#.into();
        unpriced.turn_cost_usd = None;
        let found = tasks_of(vec![priced(1, 7, true), priced(2, 8, false), unpriced.clone()], &[]);

        let all = numbers(&found);
        assert_eq!((all.tasks, all.merged, all.priced), (3, 2, 2));
        assert_eq!(
            all.cost_usd_per_merged,
            Some(6.0),
            "the failed attempt is paid by the merged one"
        );
        assert_eq!(all.working_seconds_per_merged, Some(15));

        unpriced.archive_id = 1;
        unpriced.session_key = "b".into();
        unpriced.target_number = Some(7);
        let part = numbers(&tasks_of(vec![priced(1, 7, true), unpriced], &[]));
        assert_eq!(
            (part.cost_usd_per_merged, part.priced),
            (None, 0),
            "a part of the cost is not the cost"
        );
    }

    #[test]
    fn what_no_session_knows_is_not_available_and_never_zero() {
        let numbers = numbers(&tasks_of(vec![issue(1, "a", 7)], &[]));

        assert_eq!((numbers.tasks, numbers.merged), (1, 0));
        assert_eq!((numbers.tested_known, numbers.waiting_known), (0, 0));
        assert_eq!(
            (
                numbers.working_seconds_per_merged,
                numbers.waiting_seconds,
                numbers.waiting_seconds_per_task,
                numbers.interruptions_per_task,
            ),
            (None, None, None, None)
        );
    }

    #[test]
    fn a_task_whose_sessions_differ_is_mixed_and_a_subagent_makes_no_difference() {
        let with = |archive, key: &str, number, effort: Option<&str>| {
            let mut row = issue(archive, key, number);
            row.effort = effort.map(str::to_owned);
            row
        };
        let mut subagent = with(1, "s", 7, Some("low"));
        subagent.parent_key = Some("a".into());
        subagent.models = r#"["claude-haiku-5-5"]"#.into();
        let mut only_opened = with(1, "o", 7, None);
        only_opened.tool_calls = 0;
        let found = tasks_of(
            vec![
                with(1, "a", 7, Some("high")),
                subagent,
                only_opened,
                with(2, "a", 8, Some("high")),
                with(2, "b", 8, Some("low")),
                with(3, "a", 9, None),
                with(4, "a", 10, Some("low")),
                with(5, "a", 11, Some("low")),
                with(5, "b", 11, None),
            ],
            &[],
        );

        assert_eq!(
            labels(&found, Dimension::Effort),
            [
                ("low".into(), 1),
                ("high".into(), 1),
                ("mixed".into(), 2),
                ("unknown".into(), 1)
            ]
        );
        assert_eq!(labels(&found, Dimension::Model), [("claude-opus-5-5".into(), 5)]);
        assert!(
            compare(&found.iter().collect::<Vec<_>>(), Dimension::Effort)
                .iter()
                .all(|group| group.few)
        );
    }

    #[test]
    fn a_later_stage_implies_the_earlier_ones() {
        let mut merged = issue(1, "a", 7);
        merged.pull_merged = true;
        let mut pushed = issue(2, "a", 8);
        pushed.pushed_branch = true;
        let found = tasks_of(vec![merged, pushed, issue(3, "a", 9)], &[]);

        let funnel = funnel(&found.iter().collect::<Vec<_>>());

        let reached: Vec<usize> = funnel.stages.iter().map(|stage| stage.tasks).collect();
        assert_eq!(reached, [3, 2, 1, 1, 1]);
        assert_eq!((funnel.from_github, funnel.from_sessions), (0, 1));
    }

    #[test]
    fn what_github_says_wins_over_the_sessions() {
        let mut says_merged = issue(1, "a", 7);
        says_merged.pull_merged = true;
        let mut green = pull(20, "issues/8-docs", PullState::Open);
        green.checks_green = Some(true);
        let found = tasks_of(
            vec![
                says_merged,
                issue(2, "a", 8),
                issue(3, "a", 9),
                issue(4, "a", 10),
                session(5, "a", "pull", Some(12)),
            ],
            &[
                pull(15, "issues/7", PullState::Closed),
                green,
                pull(21, "issues/9", PullState::Merged),
                pull(22, "issues/9", PullState::Closed),
                pull(23, "issues/100", PullState::Merged),
                pull(12, "whatever", PullState::Merged),
            ],
        );

        let stages: Vec<(u64, Stage, bool)> = found
            .iter()
            .map(|task| (task.key.number, task.stage, task.from_github))
            .collect();
        assert_eq!(
            stages,
            [
                (7, Stage::PullOpened, true),
                (8, Stage::ChecksGreen, true),
                (9, Stage::Merged, true),
                (10, Stage::Launched, false),
                (12, Stage::Merged, true),
            ]
        );
        assert!(found[0].checks_unknown);
        assert!(!found[1].checks_unknown);
    }

    #[test]
    fn a_size_is_the_merged_lines_and_unknown_when_github_did_not_say() {
        let lines = |number, branch, state, lines| {
            let mut pull = pull(number, branch, state);
            pull.changed_lines = lines;
            pull
        };
        let found = tasks_of(
            (7..=11).map(|number| issue(number, "a", number)).collect(),
            &[
                lines(20, "issues/7", PullState::Merged, Some(100)),
                lines(21, "issues/7", PullState::Closed, Some(9000)),
                lines(22, "issues/8", PullState::Merged, Some(100)),
                lines(23, "issues/8-more", PullState::Merged, Some(1)),
                lines(24, "issues/9", PullState::Open, Some(501)),
                lines(25, "issues/10", PullState::Merged, None),
            ],
        );

        let sizes: Vec<Option<Size>> = found.iter().map(|task| task.size).collect();
        assert_eq!(
            sizes,
            [Some(Size::Small), Some(Size::Medium), Some(Size::Large), None, None]
        );
        assert_eq!(
            labels(&found, Dimension::Size),
            [
                ("small".into(), 1),
                ("medium".into(), 1),
                ("large".into(), 1),
                ("unknown".into(), 2)
            ]
        );
        let unknown = Filters {
            size: Some("unknown".into()),
            ..Filters::default()
        };
        assert_eq!(found.iter().filter(|task| unknown.admits(task)).count(), 2);
    }

    #[test]
    fn the_last_session_that_edited_says_whether_the_task_was_tested() {
        let with = |archive, key: &str, number, day, tested| {
            let mut row = issue(archive, key, number);
            row.ended_at = Some(at(day));
            row.tested = tested;
            row
        };
        let said = numbers(&tasks_of(
            vec![
                with(1, "a", 7, 1, Some(Tested::NotRun)),
                with(1, "b", 7, 2, Some(Tested::Passed)),
                with(1, "c", 7, 3, None),
                with(2, "a", 8, 1, Some(Tested::Failed)),
                with(3, "a", 9, 1, Some(Tested::NotRun)),
                with(4, "a", 10, 1, None),
            ],
            &[],
        ));

        assert_eq!((said.tested, said.tests_failed, said.tested_known), (2, 1, 3));
        assert_eq!(said.tests_unproven, 0);

        let ran = with(5, "a", 11, 1, Some(Tested::Ran));
        let said = numbers(&tasks_of(vec![ran.clone()], &[]));
        assert_eq!((said.tested, said.tests_failed, said.tests_unproven), (1, 0, 1));
        let session = counted(vec![ran]).remove(0);
        assert_eq!(flags(&session), [], "a run without a known end is no reason to read it");
    }

    #[test]
    fn what_an_agent_says_a_session_cost_has_its_subagents_in_it() {
        let mut parent = issue(1, "a", 7);
        parent.cost_usd = Some(5.0);
        parent.pull_merged = true;
        let mut subagent = issue(1, "s", 7);
        subagent.parent_key = Some("a".into());
        (subagent.turns, subagent.turn_cost_usd) = (2, Some(1.0));

        let said = numbers(&tasks_of(vec![parent.clone(), subagent.clone()], &[]));
        assert_eq!(said.cost_usd_per_merged, Some(5.0));

        parent.cost_usd = None;
        (parent.turns, parent.turn_cost_usd) = (3, Some(1.0));
        let estimated = numbers(&tasks_of(vec![parent, subagent], &[]));
        assert_eq!(estimated.cost_usd_per_merged, Some(5.0));
    }

    #[test]
    fn a_task_counts_in_the_week_of_its_newest_session() {
        let on = |archive, number, day| {
            let mut row = issue(archive, "a", number);
            row.started_at = Some(at(day));
            row
        };
        let mut merged = on(3, 8, -13);
        merged.pull_merged = true;
        let found = tasks_of(vec![on(1, 7, -10), on(2, 7, -1), merged], &[]);

        let weeks = weekly(&found.iter().collect::<Vec<_>>(), 4, at(0));

        let counts: Vec<(usize, usize)> = weeks.iter().map(|week| (week.tasks, week.merged)).collect();
        assert_eq!(counts, [(0, 0), (0, 0), (1, 1), (1, 0)]);
        assert_eq!(weeks[0].from, range_start(4, at(0)));
    }

    #[test]
    fn failing_calls_are_counted_for_each_repository_apart() {
        let call = |repository: &str, name: &str, calls, failures| {
            (
                repository.to_owned(),
                CallCount {
                    name: name.to_owned(),
                    calls,
                    failures,
                },
            )
        };
        let top = top_calls([
            call("a/a", "cargo test", 10, 3),
            call("a/a", "cargo test", 5, 2),
            call("a/b", "cargo test", 9, 4),
            call("a/a", "Edit", 9, 9),
            call("a/a", "Read", 90, 0),
        ]);

        let counts: Vec<(&str, &str, i64, i64)> = top
            .iter()
            .map(|call| (call.repository.as_str(), call.name.as_str(), call.calls, call.failures))
            .collect();
        assert_eq!(
            counts,
            [
                ("a/a", "Edit", 9, 9),
                ("a/a", "cargo test", 15, 5),
                ("a/b", "cargo test", 9, 4)
            ]
        );
    }

    #[test]
    fn a_session_is_worth_reading_for_the_rules_that_match_it() {
        let mut looped = issue(1, "a", 7);
        looped.loops = Some(2);
        let mut bad = issue(2, "a", 8);
        (bad.loops, bad.rebuilds, bad.tested) = (Some(1), 3, Some(Tested::NotRun));
        let mut good = issue(3, "a", 9);
        (good.loops, good.tested) = (Some(0), Some(Tested::Passed));
        let sessions = counted(vec![looped, bad, good]);

        let found = worth_reading(&sessions);

        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0.session.archive_id, 2, "three rules matched");
        assert_eq!(
            found[0].1,
            [
                Flag::Loop { times: 1 },
                Flag::UntestedFinish { tested: Tested::NotRun },
                Flag::CacheRebuild { times: 3 }
            ]
        );
        assert_eq!(found[1].1, [Flag::Loop { times: 2 }]);
    }

    #[test]
    fn a_threads_child_thread_is_its_subagent() {
        let native = |key: &str, model: &str, effort: &str| {
            let mut row = issue(1, key, 7);
            row.models = format!(r#"["{model}"]"#);
            row.effort = Some(effort.into());
            (row.model_seconds, row.tool_seconds, row.interruptions) = (Some(100), Some(500), Some(1));
            (row.turns, row.turn_cost_usd, row.pull_merged) = (1, Some(1.0), true);
            row
        };
        let thread = |key: &str, native: &str, parent: Option<&str>, day| {
            let mut row = issue(1, key, 7);
            row.agent = Agent::T3;
            row.effort = None;
            row.native_key = Some(native.into());
            row.parent_key = parent.map(str::to_owned);
            row.ended_at = Some(at(day));
            row
        };
        let mut said = native("a", "claude-opus-5-5", "high");
        said.cost_usd = Some(5.0);
        let found = tasks_of(
            vec![
                said,
                thread("t", "a", None, 1),
                // A later thread on the same session is the one kept.
                thread("v", "a", None, 2),
                native("b", "claude-haiku-5-5", "low"),
                thread("u", "b", Some("t"), 1),
                native("c", "claude-haiku-5-5", "low"),
                thread("w", "c", Some("u"), 1),
            ],
            &[],
        );

        assert_eq!(labels(&found, Dimension::Effort), [("high".into(), 1)]);
        assert_eq!(labels(&found, Dimension::Model), [("claude-opus-5-5".into(), 1)]);
        let numbers = numbers(&found);
        assert_eq!(numbers.working_seconds_per_merged, Some(600));
        assert_eq!(numbers.interruptions_per_task, Some(1.0));
        assert_eq!(
            numbers.cost_usd_per_merged,
            Some(7.0),
            "a child thread's session is not in what the agent says the parent cost"
        );
    }

    #[test]
    fn a_task_whose_sessions_say_nothing_of_a_cost_has_none() {
        let mut talked = issue(1, "t", 7);
        talked.agent = Agent::T3;
        (talked.tool_calls, talked.prompts, talked.pull_merged) = (0, 2, true);
        let mut opened = issue(3, "a", 9);
        (opened.tool_calls, opened.prompts) = (0, 0);
        let mut priced = issue(2, "a", 8);
        (priced.turns, priced.turn_cost_usd, priced.pull_merged) = (2, Some(5.0), true);
        let mut beside = talked.clone();
        (beside.archive_id, beside.target_number) = (2, Some(8));

        let some = numbers(&tasks_of(vec![talked, opened, priced.clone()], &[]));
        assert_eq!((some.cost_usd_per_merged, some.priced), (Some(10.0), 1));
        let none = numbers(&tasks_of(vec![priced, beside], &[]));
        assert_eq!(
            (none.cost_usd_per_merged, none.priced),
            (None, 0),
            "what the thread cost is not known"
        );
    }
}
