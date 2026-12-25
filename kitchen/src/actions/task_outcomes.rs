//! What GitHub says of the pull requests made for a task (`docs/session-insights.md`,
//! "Outcomes"), kept for good: the status cache holds an answer for seven days, and a Box goes. The
//! Kitchen keeps it when it learns it, from the pull request status of the Box list and from the
//! App's webhooks, and [`refresh`] asks for the tasks whose state is not final, as the Kitchen's
//! App and never as a person.

use std::collections::{HashMap, HashSet};

use laravel::cache;
use laravel::db;
use laravel::model::update;
use laravel::time::{SignedDuration, Timestamp, ToSpan};

use crate::actions::github::pulls::{AppReader, Budget, BudgetSpent, PullAnswer};
use crate::actions::github::{RateLimited, Repository};
use crate::actions::github_app;
use crate::actions::launch::{LaunchTarget, TargetKind};
use crate::actions::pull_status::{self, Checks, PullState};
use crate::models::{Archive, BoxRecord, PullOutcome, TaskRefresh};

/// Requests to GitHub in one run, which starts every 15 minutes: 240 an hour at most, of the 5,000
/// or more an installation has.
pub const REQUESTS_PER_RUN: u32 = 60;
/// Tasks in one run.
pub const TASKS_PER_RUN: u64 = 20;
/// A run ends when the App has fewer requests than this left in its hour: its Boxes' tokens share
/// the limit.
pub const RESERVE: i64 = 1000;
/// Pull requests of one task a run asks about one by one, those first that become final by it. Their
/// states come from the repository's list.
const PULLS_OF_A_TASK: usize = 5;
/// And of those that are too old for the list, which nothing else tells of. One takes three requests at
/// most, so that a task fits in a run: a task that did not would come first in every run.
const OLDER_PULLS_OF_A_TASK: usize = 14;
const _: () = assert!(2 + 3 * (PULLS_OF_A_TASK + OLDER_PULLS_OF_A_TASK) <= REQUESTS_PER_RUN as usize);
/// A task is asked about again after a quarter of the time nothing happened to it, within these.
const SOONEST: SignedDuration = SignedDuration::from_hours(1);
const LATEST: SignedDuration = SignedDuration::from_hours(7 * 24);
/// A task without a pull request that is not final is asked about no more once nothing happened to it
/// for this long, until a Box is launched for it or a pull request comes.
const GIVE_UP: SignedDuration = SignedDuration::from_hours(90 * 24);
/// How long a repository without the App waits.
const WITHOUT_APP: SignedDuration = SignedDuration::from_hours(24);
/// How long no run asks after a rate limit that did not say when it ends.
const PAUSE: SignedDuration = SignedDuration::from_hours(1);
/// Failures in a row after which a run ends: GitHub is down.
const FAILURES: u32 = 3;

const STORE: &str = "database";
const PAUSED: &str = "task-outcomes:paused";

/// What one answer or event says of a pull request. `None` is what it does not say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Learned {
    pub number: u64,
    /// `None` for a fork's.
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub state: PullState,
    pub checks_green: Option<bool>,
    pub changed_lines: Option<i64>,
    pub merged_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl Learned {
    pub fn of(repository: &Repository, answer: &PullAnswer, checks: Option<Checks>) -> Self {
        Self {
            number: answer.number,
            branch: pull_status::own_branch(answer, repository).map(str::to_owned),
            head_sha: Some(answer.head.sha.clone()),
            state: pull_status::state_of(answer),
            // `Checks::None` is also what a token that may not read them gets.
            checks_green: match checks {
                Some(Checks::Passing) => Some(true),
                Some(Checks::Failing) => Some(false),
                Some(Checks::Pending | Checks::None) | None => None,
            },
            changed_lines: answer
                .additions
                .zip(answer.deletions)
                .map(|(added, removed)| added + removed),
            merged_at: answer.merged_at.as_deref().and_then(|at| at.parse().ok()),
            updated_at: answer.updated_at.parse().ok(),
        }
    }

    /// Whether `known` already holds all this says.
    fn is_known(&self, known: &PullOutcome) -> bool {
        fn holds<T: PartialEq>(said: &Option<T>, known: &Option<T>) -> bool {
            said.is_none() || said == known
        }

        self.state == known.state
            && holds(&self.branch, &known.branch)
            && holds(&self.head_sha, &known.head_sha)
            && holds(&self.checks_green, &known.checks_green)
            && holds(&self.changed_lines, &known.changed_lines)
            && holds(&self.merged_at, &known.merged_at)
            && holds(&self.updated_at, &known.pull_updated_at)
    }
}

/// Keeps what was learned of a pull request, when it is one of a task: a Box or an archive is for
/// it, or for the issue whose branch it comes from. What is not said keeps what is known, but the
/// checks of a commit say nothing of the next one, and neither does the size of one that is final
/// now. An answer older than the one kept changes nothing, so events may come twice and in any order.
pub async fn record(repository: &Repository, learned: &Learned) -> laravel::Result<()> {
    let (owner, repo) = lower(repository);
    let number = learned.number;
    let known = PullOutcome::first_where(
        PullOutcome::owner.eq(&owner) & PullOutcome::repo.eq(&repo) & PullOutcome::number.eq(number),
    )
    .await?;
    match &known {
        Some(known) if learned.is_known(known) => return Ok(()),
        None if !is_a_tasks(&owner, &repo, learned).await? => return Ok(()),
        _ => {}
    }

    let Learned {
        branch,
        head_sha,
        state,
        checks_green,
        changed_lines,
        merged_at,
        updated_at,
        ..
    } = learned.clone();
    let now = Timestamp::from(laravel::now());
    // One statement, because the web server and the queue worker both write.
    db::query!(
        "INSERT INTO pull_outcomes (owner, repo, number, branch, head_sha, state, checks_green, changed_lines, \
                                    merged_at, pull_updated_at, learned_at) \
         VALUES ({owner}, {repo}, {number}, {branch}, {head_sha}, {state}, {checks_green}, {changed_lines}, \
                 {merged_at}, {updated_at}, {now}) \
         ON CONFLICT (owner, repo, number) DO UPDATE SET \
             branch = coalesce(excluded.branch, branch), \
             checks_green = CASE \
                 WHEN excluded.checks_green IS NOT NULL THEN excluded.checks_green \
                 WHEN excluded.head_sha IS NOT NULL AND excluded.head_sha IS NOT head_sha THEN NULL \
                 ELSE checks_green END, \
             head_sha = coalesce(excluded.head_sha, head_sha), \
             state = excluded.state, \
             changed_lines = CASE \
                 WHEN excluded.changed_lines IS NOT NULL THEN excluded.changed_lines \
                 WHEN excluded.state IN ('merged', 'closed') AND excluded.head_sha IS NOT NULL \
                     AND excluded.head_sha IS NOT head_sha THEN NULL \
                 ELSE changed_lines END, \
             merged_at = coalesce(excluded.merged_at, merged_at), \
             pull_updated_at = coalesce(excluded.pull_updated_at, pull_updated_at), \
             learned_at = excluded.learned_at \
         WHERE pull_updated_at IS NULL OR excluded.pull_updated_at IS NULL \
            OR excluded.pull_updated_at >= pull_updated_at"
    )
    .insert()
    .await?;

    Ok(())
}

fn lower(repository: &Repository) -> (String, String) {
    (
        repository.owner().to_ascii_lowercase(),
        repository.name().to_ascii_lowercase(),
    )
}

async fn is_a_tasks(owner: &str, repo: &str, learned: &Learned) -> laravel::Result<bool> {
    let number = learned.number;
    let head = learned.branch.clone().unwrap_or_default();
    let found = db::query!(
        "SELECT count(*) FROM (SELECT owner, repo, kind, number, branch FROM boxes \
                               UNION ALL SELECT owner, repo, kind, number, branch FROM archives) \
         WHERE lower(owner) = {owner} AND lower(repo) = {repo} \
           AND ((kind = 'pull' AND number = {number}) \
             OR (kind = 'issues' AND branch <> '' \
                 AND (branch = {head} OR substr({head}, 1, length(branch) + 1) = branch || '-')))"
    )
    .scalar::<i64>()
    .await?;

    Ok(found.unwrap_or(0) > 0)
}

/// The kept pull requests of a repository.
pub async fn of_repositories(repositories: &HashSet<(String, String)>) -> laravel::Result<Vec<PullOutcome>> {
    let owners: Vec<&str> = repositories.iter().map(|(owner, _)| owner.as_str()).collect();

    Ok(PullOutcome::query()
        .filter(PullOutcome::owner.is_in(owners))
        .order_by(PullOutcome::number.desc())
        .get()
        .await?
        .into_iter()
        .filter(|pull| repositories.contains(&(pull.owner.clone(), pull.repo.clone())))
        .collect())
}

/// Whether a pull request was made for the task of `kind` and `number`, whose Boxes work on
/// `branch`: it is the pull request, or it comes from the issue's branch or a follow-up of it.
pub fn belongs(pull: &PullOutcome, kind: &str, number: u64, branch: &str) -> bool {
    match kind {
        "pull" => pull.number == number,
        _ => {
            !branch.is_empty()
                && pull
                    .branch
                    .as_deref()
                    .is_some_and(|head| head == branch || pull_status::continues(head, branch))
        }
    }
}

fn is_final(state: PullState) -> bool {
    matches!(state, PullState::Merged | PullState::Closed)
}

/// Nothing is left to learn: it is merged or closed, and its size is known.
fn settled(pull: &PullOutcome) -> bool {
    is_final(pull.state) && pull.changed_lines.is_some()
}

/// Asks GitHub about the tasks that are due, within the run's budget. Returns how many it asked
/// about. Without the Kitchen's own App it asks nothing.
pub async fn refresh() -> laravel::Result<usize> {
    let now = Timestamp::from(laravel::now());
    if github_app::stored().await?.is_none() || cache::store(STORE)?.get::<bool>(PAUSED).await?.is_some() {
        return Ok(0);
    }
    enroll(now).await?;

    let due = TaskRefresh::query()
        .filter(TaskRefresh::next_at.le(now))
        .order_by(TaskRefresh::next_at.asc())
        .order_by(TaskRefresh::id.asc())
        .limit(TASKS_PER_RUN)
        .get()
        .await?;
    let mut run = Run {
        budget: Budget::new(REQUESTS_PER_RUN, RESERVE),
        recent: HashMap::new(),
        checks_hidden: HashSet::new(),
        without_app: HashSet::new(),
    };
    let (mut asked, mut failures) = (0, 0);
    for mut task in due {
        match run.ask(&task).await {
            Ok(Asked::Answered) => {
                let next = next_ask(&task, &pulls_of(&task).await?, now);
                update!(task {
                    next_at: next,
                    attempts: 0,
                })
                .await?;
                (asked, failures) = (asked + 1, 0);
            }
            Ok(Asked::WithoutApp) => {
                update!(task {
                    next_at: Some(now + WITHOUT_APP)
                })
                .await?;
            }
            Err(error) if error.is::<BudgetSpent>() => break,
            Err(error) => {
                if let Some(limited) = error.downcast_ref::<RateLimited>() {
                    let wait = limited.seconds_left().unwrap_or(PAUSE.as_secs());
                    cache::store(STORE)?.put(PAUSED, &true, wait.seconds()).await?;
                    tracing::warn!(wait, "GitHub's rate limit stopped the refresh of the tasks' outcomes");
                    break;
                }
                tracing::warn!(owner = task.owner, repo = task.repo, number = task.number, %error, "a task's outcome could not be asked");
                let attempts = task.attempts + 1;
                update!(task {
                    next_at: Some(now + after_failures(attempts)),
                    attempts: attempts,
                })
                .await?;
                failures += 1;
                if failures >= FAILURES {
                    break;
                }
            }
        }
    }

    Ok(asked)
}

fn after_failures(attempts: i64) -> SignedDuration {
    let hours = 1_i64 << attempts.clamp(1, 8);

    SignedDuration::from_hours(hours).min(LATEST)
}

/// When a task is asked about again. `None` when all its pull requests are final, or when it has none
/// and nothing happened to it for [`GIVE_UP`].
fn next_ask(task: &TaskRefresh, pulls: &[PullOutcome], now: Timestamp) -> Option<Timestamp> {
    if !pulls.is_empty() && pulls.iter().all(settled) {
        return None;
    }
    let last = pulls
        .iter()
        .filter_map(|pull| pull.pull_updated_at)
        .fold(task.launched_at, Timestamp::max);
    let idle = now.duration_since(last);
    if pulls.is_empty() && idle > GIVE_UP {
        return None;
    }

    Some(now + (idle / 4).clamp(SOONEST, LATEST))
}

/// Every issue and pull request with a Box or an archive has a row, due at once when it is new, when
/// a Box was launched for it since, or when it has no next time and a pull request that is not final. A task without either any more loses its row.
/// An issue's row keeps the first Box's branch, `issues/<n>`, whichever of its Boxes was launched
/// last (#547); [`branches_of`] adds the other Boxes' own.
async fn enroll(now: Timestamp) -> laravel::Result<()> {
    db::query!(
        "INSERT INTO task_refreshes (owner, repo, kind, number, branch, launched_at, next_at, attempts) \
         SELECT lower(owner), lower(repo), kind, number, \
                CASE kind WHEN 'issues' THEN 'issues/' || number ELSE branch END, max(launched_at), {now}, 0 \
         FROM (SELECT owner, repo, kind, number, branch, launched_at FROM boxes \
               UNION ALL SELECT owner, repo, kind, number, branch, launched_at FROM archives) \
         WHERE kind IN ('issues', 'pull') AND number IS NOT NULL \
         GROUP BY lower(owner), lower(repo), kind, number \
         ON CONFLICT (owner, repo, kind, number) DO UPDATE SET \
             branch = excluded.branch, launched_at = excluded.launched_at, next_at = excluded.next_at, attempts = 0 \
         WHERE excluded.launched_at > task_refreshes.launched_at"
    )
    .insert()
    .await?;
    // A pull request that was opened again, or a follow-up of one, came after the task was final.
    db::query!(
        "UPDATE task_refreshes SET next_at = {now}, attempts = 0 \
         WHERE next_at IS NULL AND EXISTS \
         (SELECT 1 FROM pull_outcomes pull \
          WHERE pull.owner = task_refreshes.owner AND pull.repo = task_refreshes.repo \
            AND (pull.state NOT IN ('merged', 'closed') OR pull.changed_lines IS NULL) \
            AND ((task_refreshes.kind = 'pull' AND pull.number = task_refreshes.number) \
              OR (task_refreshes.kind = 'issues' AND task_refreshes.branch <> '' \
                  AND (pull.branch = task_refreshes.branch \
                    OR substr(pull.branch, 1, length(task_refreshes.branch) + 1) = task_refreshes.branch || '-' \
                    OR EXISTS (SELECT 1 FROM (SELECT owner, repo, kind, number, branch FROM boxes \
                                              UNION ALL SELECT owner, repo, kind, number, branch FROM archives) made \
                               WHERE lower(made.owner) = task_refreshes.owner AND lower(made.repo) = task_refreshes.repo \
                                 AND made.kind = 'issues' AND made.number = task_refreshes.number \
                                 AND made.branch = pull.branch)))))"
    )
    .update()
    .await?;
    db::query!(
        "DELETE FROM task_refreshes WHERE NOT EXISTS \
         (SELECT 1 FROM (SELECT owner, repo, kind, number FROM boxes \
                         UNION ALL SELECT owner, repo, kind, number FROM archives) made \
          WHERE lower(made.owner) = task_refreshes.owner AND lower(made.repo) = task_refreshes.repo \
            AND made.kind = task_refreshes.kind AND made.number = task_refreshes.number)"
    )
    .delete()
    .await?;

    Ok(())
}

async fn pulls_of(task: &TaskRefresh) -> laravel::Result<Vec<PullOutcome>> {
    let branches = branches_of(task).await?;
    Ok(PullOutcome::query()
        .filter(PullOutcome::owner.eq(&task.owner) & PullOutcome::repo.eq(&task.repo))
        .get()
        .await?
        .into_iter()
        .filter(|pull| {
            branches
                .iter()
                .any(|branch| belongs(pull, &task.kind, task.number, branch))
        })
        .collect())
}

/// The branches an issue's Boxes work on: the first Box's, `issues/<n>`, which the task keeps,
/// and the branch of its own each other Box has (#547). Pull requests from any of them, or from
/// a follow-up of one, count toward the task, as Statistics counts them.
async fn branches_of(task: &TaskRefresh) -> laravel::Result<Vec<String>> {
    let mut branches = vec![task.branch.clone()];
    if task.kind != "issues" {
        return Ok(branches);
    }
    let ours =
        |owner: &str, repo: &str| owner.eq_ignore_ascii_case(&task.owner) && repo.eq_ignore_ascii_case(&task.repo);
    let boxes = BoxRecord::query()
        .filter(BoxRecord::kind.eq("issues") & BoxRecord::number.eq(task.number))
        .get()
        .await?;
    let archives = Archive::query()
        .filter(Archive::kind.eq("issues") & Archive::number.eq(task.number))
        .get()
        .await?;
    let made = boxes
        .into_iter()
        .filter(|record| record.owner_and_repo().is_ok_and(|(owner, repo)| ours(&owner, &repo)))
        .map(|record| record.branch)
        .chain(
            archives
                .into_iter()
                .filter(|archive| ours(&archive.owner, &archive.repo))
                .map(|archive| archive.branch),
        );
    for branch in made {
        if !branches.contains(&branch) {
            branches.push(branch);
        }
    }

    Ok(branches)
}

enum Asked {
    Answered,
    /// The App is not installed on the repository.
    WithoutApp,
}

/// What one run knows, so that it asks nothing twice.
struct Run {
    budget: Budget,
    /// Each repository's newest pull requests.
    recent: HashMap<Repository, Vec<PullAnswer>>,
    /// Where the App may not read the checks.
    checks_hidden: HashSet<Repository>,
    without_app: HashSet<Repository>,
}

impl Run {
    async fn ask(&mut self, task: &TaskRefresh) -> laravel::Result<Asked> {
        let known = pulls_of(task).await?;
        // A webhook or the Box list may have told it since.
        if !known.is_empty() && known.iter().all(settled) {
            return Ok(Asked::Answered);
        }
        let repository: Repository = format!("{}/{}", task.owner, task.repo).parse()?;
        if self.without_app.contains(&repository) {
            return Ok(Asked::WithoutApp);
        }
        let Ok(token) = github_app::installation_token(&repository).await? else {
            self.without_app.insert(repository);
            return Ok(Asked::WithoutApp);
        };
        let target = LaunchTarget::from_words(repository.clone(), &task.kind, Some(task.number))?;
        let mut reader = AppReader::new(token, &repository, &mut self.budget);

        let numbers: Vec<u64> = match target.kind {
            TargetKind::PullRequest(number) => vec![number],
            _ => {
                if !self.recent.contains_key(&repository) {
                    let recent = reader.pulls(None).await?;
                    self.recent.insert(repository.clone(), recent);
                }
                let recent = &self.recent[&repository];
                let branches = branches_of(task).await?;
                let mut made: Vec<PullAnswer> = recent
                    .iter()
                    .filter(|answer| {
                        pull_status::own_branch(answer, &repository).is_some_and(|head| {
                            branches
                                .iter()
                                .any(|branch| head == branch || pull_status::continues(head, branch))
                        })
                    })
                    .cloned()
                    .collect();
                // The task's pull request may be older than the 100 newest.
                if made.is_empty() && recent.len() >= 100 {
                    made = reader.pulls(Some(&task.branch)).await?;
                }
                for answer in &made {
                    record(&repository, &Learned::of(&repository, answer, None)).await?;
                }
                let listed: HashSet<u64> = made.iter().map(|answer| answer.number).collect();
                to_ask(pulls_of(task).await?, &listed)
            }
        };
        for number in numbers {
            let Some(answer) = reader.pull(number).await? else {
                continue;
            };
            // A merge needs no green checks to count.
            let merged = pull_status::state_of(&answer) == PullState::Merged;
            let checks = if merged || self.checks_hidden.contains(&repository) {
                None
            } else {
                let checks = reader.checks(&answer.head.sha).await?;
                if checks.is_none() {
                    self.checks_hidden.insert(repository.clone());
                }
                checks.as_ref().map(pull_status::checks_of)
            };
            record(&repository, &Learned::of(&repository, &answer, checks)).await?;
        }

        Ok(Asked::Answered)
    }
}

/// The pull requests of a task to ask about, of `known`: those that are not settled. One that is
/// merged or closed needs only its size, so it comes first and then never again: however many there
/// are, each has its turn.
fn to_ask(mut known: Vec<PullOutcome>, listed: &HashSet<u64>) -> Vec<u64> {
    known.retain(|pull| !settled(pull));
    known.sort_by_key(|pull| (!is_final(pull.state), std::cmp::Reverse(pull.number)));
    let (new, old): (Vec<u64>, Vec<u64>) = known
        .iter()
        .map(|pull| pull.number)
        .partition(|number| listed.contains(number));

    new.into_iter()
        .take(PULLS_OF_A_TASK)
        .chain(old.into_iter().take(OLDER_PULLS_OF_A_TASK))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hours: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + hours * 3600).unwrap()
    }

    fn task() -> TaskRefresh {
        TaskRefresh {
            id: 1,
            owner: "moyn-dev".into(),
            repo: "kitchen".into(),
            kind: "issues".into(),
            number: 7,
            branch: "issues/7".into(),
            launched_at: at(0),
            next_at: None,
            attempts: 0,
            __connection: Default::default(),
        }
    }

    fn pull(state: PullState, lines: Option<i64>) -> PullOutcome {
        PullOutcome {
            id: 1,
            owner: "moyn-dev".into(),
            repo: "kitchen".into(),
            number: 15,
            branch: Some("issues/7".into()),
            head_sha: None,
            state,
            checks_green: None,
            changed_lines: lines,
            merged_at: None,
            pull_updated_at: Some(at(8)),
            learned_at: at(8),
            __connection: Default::default(),
        }
    }

    #[test]
    fn a_task_is_asked_again_less_often_the_longer_nothing_happened_and_never_once_final() {
        let open = [pull(PullState::Open, Some(1))];
        assert_eq!(next_ask(&task(), &[], at(1)), Some(at(2)), "an hour at least");
        assert_eq!(next_ask(&task(), &open, at(8 + 40)), Some(at(8 + 50)));
        assert_eq!(
            next_ask(&task(), &open, at(24 * 60)),
            Some(at(24 * 67)),
            "a week at most"
        );
        assert_eq!(
            next_ask(&task(), &open, at(24 * 91)),
            Some(at(24 * 98)),
            "for as long as it is open"
        );
        assert_eq!(next_ask(&task(), &[], at(24 * 91)), None);
        assert_eq!(next_ask(&task(), &[pull(PullState::Merged, Some(3))], at(9)), None);
        assert!(
            next_ask(&task(), &[pull(PullState::Merged, None)], at(9)).is_some(),
            "its size is not known yet"
        );
    }

    #[test]
    fn every_unsettled_pull_request_of_a_task_has_its_turn() {
        let numbered = |number, state, lines| PullOutcome {
            number,
            ..pull(state, lines)
        };
        let mut known: Vec<PullOutcome> = (11..=17).map(|n| numbered(n, PullState::Merged, None)).collect();
        known.extend((21..=27).map(|n| numbered(n, PullState::Open, Some(1))));
        known.push(numbered(1, PullState::Open, Some(1)));
        known.push(numbered(2, PullState::Merged, Some(1)));
        let listed: HashSet<u64> = (11..=27).collect();

        assert_eq!(to_ask(known.clone(), &listed), [17, 16, 15, 14, 13, 1]);
        for pull in &mut known {
            if pull.number > 12 && pull.state == PullState::Merged {
                pull.changed_lines = Some(3);
            }
        }
        assert_eq!(to_ask(known, &listed), [12, 11, 27, 26, 25, 1]);
    }

    #[test]
    fn a_pull_request_belongs_to_the_issue_whose_branch_it_continues() {
        let mut made = pull(PullState::Open, None);
        assert!(belongs(&made, "issues", 7, "issues/7"));
        assert!(!belongs(&made, "issues", 7, ""));
        assert!(belongs(&made, "pull", 15, "whatever"));
        assert!(!belongs(&made, "pull", 7, "issues/7"));
        made.branch = Some("issues/7-docs".into());
        assert!(belongs(&made, "issues", 7, "issues/7"));
        made.branch = Some("issues/71".into());
        assert!(!belongs(&made, "issues", 7, "issues/7"));
    }
}
