//! The numbers of one session, a pure function of its events.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use laravel::time::Timestamp;
use regex::Regex;

use super::{Event, What};

/// A commit, a push, a pull request opened or merged, by the command line that does it.
static COMMIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bgit\b(?:\s+-[cC]\s+\S+)*\s+commit\b").unwrap());
static PUSH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bgit\b(?:\s+-[cC]\s+\S+)*\s+push\b").unwrap());
static PULL_CREATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bgh\s+pr\s+create\b").unwrap());
static PULL_MERGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bgh\s+pr\s+merge\b").unwrap());

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metrics {
    pub started_at: Option<Timestamp>,
    pub ended_at: Option<Timestamp>,
    pub duration_seconds: i64,
    pub prompts: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    /// Tool calls that repeat a call of the same tool with the same input that failed.
    pub retries: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_usd: Option<f64>,
    pub errors: i64,
    pub commits: i64,
    pub pushed_branch: bool,
    pub pull_opened: bool,
    pub pull_merged: bool,
    /// Seconds from the start to the first commit, and to the pull request.
    pub first_commit_seconds: Option<i64>,
    pub pull_seconds: Option<i64>,
    /// In the order the session used them.
    pub models: Vec<String>,
}

impl Metrics {
    /// Tokens in and out for each prompt. `None` without a prompt.
    pub fn tokens_per_prompt(&self) -> Option<i64> {
        (self.prompts > 0).then(|| (self.input_tokens + self.output_tokens) / self.prompts)
    }

    /// The share of tool calls that failed. `None` without a tool call.
    pub fn tool_error_rate(&self) -> Option<f64> {
        (self.tool_calls > 0).then(|| self.tool_errors as f64 / self.tool_calls as f64)
    }
}

/// What a tool call does to the outcome, once it succeeded.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Commit,
    Push,
    PullCreate,
    PullMerge,
}

/// The session's numbers. A commit, push or pull request counts when its tool call did not fail;
/// a call whose end is not in the transcript counts as done.
pub fn of(events: &[Event]) -> Metrics {
    let mut metrics = Metrics::default();
    let mut calls: HashMap<&str, (String, Vec<Outcome>, Option<Timestamp>)> = HashMap::new();
    let mut failed: HashSet<String> = HashSet::new();
    let mut ended: HashSet<&str> = HashSet::new();
    let mut done: Vec<(Outcome, Option<Timestamp>)> = Vec::new();

    for event in events {
        if let Some(at) = event.at {
            metrics.started_at = Some(metrics.started_at.map_or(at, |first| first.min(at)));
            metrics.ended_at = Some(metrics.ended_at.map_or(at, |last| last.max(at)));
        }
        match &event.what {
            What::Prompt(_) => metrics.prompts += 1,
            What::Said => {}
            What::Tool { id, name, input } => {
                metrics.tool_calls += 1;
                let key = format!("{name}\u{0}{input}");
                if failed.remove(&key) {
                    metrics.retries += 1;
                }
                calls.insert(id.as_str(), (key, outcomes(name, input), event.at));
            }
            What::Result { id, error } => {
                ended.insert(id.as_str());
                let Some((key, outcomes, at)) = calls.get(id.as_str()) else {
                    continue;
                };
                if *error {
                    metrics.tool_errors += 1;
                    failed.insert(key.clone());
                } else {
                    done.extend(outcomes.iter().map(|outcome| (*outcome, event.at.or(*at))));
                }
            }
            What::Usage { input, output } => {
                metrics.input_tokens += input;
                metrics.output_tokens += output;
            }
            What::Model(model) => {
                if !model.is_empty() && !metrics.models.contains(model) {
                    metrics.models.push(model.clone());
                }
            }
            What::Cost(cost) => metrics.cost_usd = Some(*cost),
            What::Error => metrics.errors += 1,
            What::PullRequest => done.push((Outcome::PullCreate, event.at)),
        }
    }
    for (id, (_, outcomes, at)) in &calls {
        if !ended.contains(id) {
            done.extend(outcomes.iter().map(|outcome| (*outcome, *at)));
        }
    }
    done.sort_by_key(|(_, at)| *at);

    let since_start = |at: Option<Timestamp>| -> Option<i64> {
        Some(at?.as_second() - metrics.started_at?.as_second()).map(|seconds| seconds.max(0))
    };
    for (outcome, at) in done {
        match outcome {
            Outcome::Commit => {
                metrics.commits += 1;
                if metrics.first_commit_seconds.is_none() {
                    metrics.first_commit_seconds = since_start(at);
                }
            }
            Outcome::Push => metrics.pushed_branch = true,
            Outcome::PullCreate => {
                if !metrics.pull_opened {
                    metrics.pull_seconds = since_start(at);
                }
                metrics.pull_opened = true;
            }
            Outcome::PullMerge => metrics.pull_merged = true,
        }
    }
    if let (Some(start), Some(end)) = (metrics.started_at, metrics.ended_at) {
        metrics.duration_seconds = end.as_second() - start.as_second();
    }

    metrics
}

/// What a tool call does, when it is a command line.
fn outcomes(name: &str, input: &str) -> Vec<Outcome> {
    let name = name.to_ascii_lowercase();
    let shell = ["bash", "shell", "exec", "command"]
        .iter()
        .any(|word| name.contains(word));
    if !shell {
        return Vec::new();
    }

    [
        (&*COMMIT, Outcome::Commit),
        (&*PUSH, Outcome::Push),
        (&*PULL_CREATE, Outcome::PullCreate),
        (&*PULL_MERGE, Outcome::PullMerge),
    ]
    .into_iter()
    .filter(|(pattern, _)| pattern.is_match(input))
    .map(|(_, outcome)| outcome)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> Option<Timestamp> {
        Some(Timestamp::from_second(1_800_000_000 + second).unwrap())
    }

    fn tool(second: i64, id: &str, name: &str, input: &str) -> Event {
        Event::new(
            at(second),
            What::Tool {
                id: id.to_owned(),
                name: name.to_owned(),
                input: input.to_owned(),
            },
        )
    }

    fn result(second: i64, id: &str, error: bool) -> Event {
        Event::new(
            at(second),
            What::Result {
                id: id.to_owned(),
                error,
            },
        )
    }

    #[test]
    fn a_session_is_counted_from_its_events() {
        let events = vec![
            Event::new(at(0), What::Prompt("Fix it".into())),
            Event::new(at(1), What::Model("claude-opus".into())),
            Event::new(at(1), What::Usage { input: 100, output: 10 }),
            tool(2, "a", "Bash", "cargo test"),
            result(3, "a", true),
            tool(4, "b", "Bash", "cargo test"),
            result(5, "b", false),
            tool(6, "c", "Bash", "git add -A && git commit -m fix"),
            result(7, "c", false),
            tool(8, "d", "Bash", "git push -u origin HEAD"),
            result(9, "d", false),
            tool(10, "e", "Bash", "gh pr create --fill"),
            result(12, "e", false),
            Event::new(at(13), What::Prompt("Merge it".into())),
            Event::new(at(14), What::Usage { input: 50, output: 5 }),
            Event::new(at(15), What::Cost(0.5)),
            Event::new(at(16), What::Cost(1.25)),
            Event::new(at(20), What::Error),
        ];

        let metrics = of(&events);

        assert_eq!(metrics.prompts, 2);
        assert_eq!(metrics.tool_calls, 5);
        assert_eq!(metrics.tool_errors, 1);
        assert_eq!(metrics.retries, 1);
        assert_eq!((metrics.input_tokens, metrics.output_tokens), (150, 15));
        assert_eq!(metrics.tokens_per_prompt(), Some(82));
        assert_eq!(metrics.tool_error_rate(), Some(0.2));
        assert_eq!(metrics.cost_usd, Some(1.25));
        assert_eq!(metrics.errors, 1);
        assert_eq!(metrics.commits, 1);
        assert!(metrics.pushed_branch);
        assert!(metrics.pull_opened);
        assert!(!metrics.pull_merged);
        assert_eq!(metrics.first_commit_seconds, Some(7));
        assert_eq!(metrics.pull_seconds, Some(12));
        assert_eq!(metrics.duration_seconds, 20);
        assert_eq!(metrics.models, ["claude-opus"]);
    }

    #[test]
    fn a_failed_commit_is_no_commit_and_a_call_without_an_end_counts_as_done() {
        let events = vec![
            tool(0, "a", "Bash", "git commit -m one"),
            result(1, "a", true),
            tool(2, "b", "exec_command", "gh pr merge 3 --squash"),
        ];

        let metrics = of(&events);

        assert_eq!(metrics.commits, 0);
        assert!(metrics.pull_merged);
        assert_eq!(metrics.retries, 0);
    }

    #[test]
    fn a_command_named_in_a_file_is_no_commit() {
        let events = vec![tool(0, "a", "Grep", "git commit"), result(1, "a", false)];

        assert_eq!(of(&events).commits, 0);
    }

    #[test]
    fn a_session_without_times_has_no_duration() {
        let metrics = of(&[Event::new(None, What::Prompt("hi".into()))]);

        assert_eq!(metrics.duration_seconds, 0);
        assert_eq!(metrics.started_at, None);
        assert_eq!(metrics.tokens_per_prompt(), Some(0));
        assert_eq!(metrics.tool_error_rate(), None);
    }
}
