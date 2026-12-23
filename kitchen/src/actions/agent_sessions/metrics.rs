//! The numbers of one session, a pure function of its events.

use std::collections::{HashMap, HashSet};

use laravel::time::Timestamp;

use super::commands::Outcome;
use super::tools::{self, ToolKind};
use super::{Event, Turn, What, insights, pricing};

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
    /// Model calls (#524).
    pub turns: i64,
    /// The last turn's context, and the largest.
    pub context_tokens: i64,
    pub peak_context_tokens: i64,
    /// The turn, counted from 1, since which the context has been larger than [`LARGE_CONTEXT`]
    /// without a break; `None` while it is not. A turn at or under the limit and a compaction
    /// record both end the run, so a context that is large again gets a later turn: this names one
    /// occurrence of a large context.
    pub large_since_turn: Option<i64>,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub rebuilds: Vec<Rebuild>,
    /// What the last turn cost, `None` when its model has no price.
    pub last_turn_cost_usd: Option<f64>,
    /// The average cost of the turns with a price.
    pub turn_cost_usd: Option<f64>,
    /// The share of the priced turns' cost spent on turns whose context is larger than
    /// [`LARGE_CONTEXT`].
    pub over_200k_share: Option<f64>,
}

/// More tokens than this is a large context.
pub const LARGE_CONTEXT: i64 = 200_000;

/// A turn that is not the session's first, that wrote more than half of its context to the cache,
/// while the context did not shrink: the cache had to be built again.
#[derive(Debug, Clone, PartialEq)]
pub struct Rebuild {
    pub at: Option<Timestamp>,
    pub context_tokens: i64,
    pub cache_write_tokens: i64,
    pub seconds_since_previous: Option<i64>,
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

/// A call's identity, what it is, its outcomes and its time.
type Call<'a> = (u64, &'a ToolKind, &'a [Outcome], Option<Timestamp>);

/// The session's numbers. A commit, push or pull request counts when the end of its call proves
/// it ([`tools::done`]).
pub fn of(events: &[Event]) -> Metrics {
    let mut metrics = Metrics::default();
    let mut calls: HashMap<&str, Call> = HashMap::new();
    let mut failed: HashSet<u64> = HashSet::new();
    // Calls whose outcomes are counted.
    let mut settled: HashSet<&str> = HashSet::new();
    let mut done: Vec<(Outcome, Option<Timestamp>)> = Vec::new();
    let mut turns = Turns::default();

    for event in events {
        // The end of a command that outlived its call, or a second record of the same end.
        if let What::Finished { id, output } = &event.what
            && let Some(&(_, kind, outcomes, _)) = calls.get(id.as_str())
            && !settled.contains(id.as_str())
        {
            let proved = tools::done(kind, outcomes, output);
            if !proved.is_empty() {
                settled.insert(id.as_str());
            }
            done.extend(proved.into_iter().map(|outcome| (outcome, event.at)));
        }
        // What only the insight reads, and no work of the session: its time is not the session's.
        if matches!(
            event.what,
            What::Finished { .. }
                | What::Compaction
                | What::Effort(_)
                | What::Permission(_)
                | What::Plan(_)
                | What::Version(_)
        ) {
            continue;
        }
        if let Some(at) = event.at {
            metrics.started_at = Some(metrics.started_at.map_or(at, |first| first.min(at)));
            metrics.ended_at = Some(metrics.ended_at.map_or(at, |last| last.max(at)));
        }
        match &event.what {
            What::Prompt(_) => metrics.prompts += 1,
            What::Tool {
                id,
                identity,
                kind,
                outcomes,
                ..
            } => {
                metrics.tool_calls += 1;
                if failed.remove(identity) {
                    metrics.retries += 1;
                }
                calls.insert(id.as_str(), (*identity, kind, outcomes, event.at));
            }
            What::Result { id, error, output } => {
                let Some(&(identity, kind, outcomes, at)) = calls.get(id.as_str()) else {
                    continue;
                };
                if error.is_some() {
                    metrics.tool_errors += 1;
                    failed.insert(identity);
                }
                // Another tool's failure is in `error`; what a command did before it failed, git says.
                if (error.is_none() || matches!(kind, ToolKind::Shell(_))) && !settled.contains(id.as_str()) {
                    let proved = tools::done(kind, outcomes, output);
                    if !proved.is_empty() {
                        settled.insert(id.as_str());
                    }
                    done.extend(proved.into_iter().map(|outcome| (outcome, event.at.or(at))));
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
            What::Turn(turn) => turns.add(&mut metrics, event.at, turn),
            What::Cost(cost) => metrics.cost_usd = Some(*cost),
            What::Error => metrics.errors += 1,
            What::PullRequest => done.push((Outcome::PullCreate, event.at)),
            _ => {}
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
    turns.finish(&mut metrics);
    metrics.large_since_turn = large_since_turn(events);

    metrics
}

/// Since which turn the context has been large without a break, in the order of time: a parser
/// gives its turns after its other events (Claude Code's), so a compaction is placed by its time.
fn large_since_turn(events: &[Event]) -> Option<i64> {
    let mut turns = 0;
    let mut since = None;
    for event in insights::ordered(events) {
        match &event.what {
            What::Compaction => since = None,
            What::Turn(turn) => {
                turns += 1;
                since = match since {
                    _ if turn.context() <= LARGE_CONTEXT => None,
                    Some(since) => Some(since),
                    None => Some(turns),
                };
            }
            _ => {}
        }
    }

    since
}

/// What the turns add up to, as they come.
#[derive(Default)]
struct Turns {
    previous: Option<(Option<Timestamp>, i64)>,
    priced: i64,
    cost: f64,
    large_cost: f64,
}

impl Turns {
    fn add(&mut self, metrics: &mut Metrics, at: Option<Timestamp>, turn: &Turn) {
        let context = turn.context();
        metrics.turns += 1;
        metrics.context_tokens = context;
        metrics.peak_context_tokens = metrics.peak_context_tokens.max(context);
        metrics.cache_read_tokens += turn.cache_read;
        metrics.cache_write_tokens += turn.cache_write();
        if let Some((previous_at, previous_context)) = self.previous
            && turn.cache_write() * 2 > context
            && context >= previous_context
        {
            metrics.rebuilds.push(Rebuild {
                at,
                context_tokens: context,
                cache_write_tokens: turn.cache_write(),
                seconds_since_previous: at
                    .zip(previous_at)
                    .map(|(at, previous)| at.as_second() - previous.as_second()),
            });
        }
        self.previous = Some((at, context));

        let cost = pricing::turn_cost(turn);
        metrics.last_turn_cost_usd = cost;
        if let Some(cost) = cost {
            self.priced += 1;
            self.cost += cost;
            if context > LARGE_CONTEXT {
                self.large_cost += cost;
            }
        }
    }

    fn finish(self, metrics: &mut Metrics) {
        if self.priced == 0 {
            return;
        }
        metrics.turn_cost_usd = Some(self.cost / self.priced as f64);
        metrics.over_200k_share = (self.cost > 0.0).then(|| self.large_cost / self.cost);
    }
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
            What::tool(id, name, input.to_owned(), &serde_json::Value::Null),
        )
    }

    fn result(second: i64, id: &str, error: bool) -> Event {
        Event::new(at(second), What::result(id, error, (!error).then_some(0), ""))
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
    fn a_failed_commit_is_no_commit_and_a_call_without_an_end_did_nothing() {
        let events = vec![
            tool(0, "a", "Bash", "git commit -m one"),
            result(1, "a", true),
            tool(2, "b", "exec_command", "gh pr merge 3 --squash"),
        ];

        let metrics = of(&events);

        assert_eq!(metrics.commits, 0);
        assert!(!metrics.pull_merged);
        assert_eq!(metrics.retries, 0);
    }

    #[test]
    fn a_pull_request_tool_counts_in_each_agents_way_of_naming_it() {
        for (create, merge) in [
            ("mcp__t3-code__pull_request_create", "mcp__t3-code__pull_request_merge"),
            ("mcp__t3_code__pull_request_create", "mcp__t3_code__pull_request_merge"),
            ("t3-code.pull_request_create", "t3-code.pull_request_merge"),
            ("mcp__github__create_pull_request", "mcp__github__merge_pull_request"),
            (
                "mcp__plugin_github_github__create_pull_request",
                "mcp__plugin_github_github__merge_pull_request",
            ),
            ("github.create_pull_request", "github.merge_pull_request"),
        ] {
            let done = of(&[
                tool(0, "a", create, "{}"),
                result(1, "a", false),
                tool(2, "b", merge, "{}"),
                result(3, "b", true),
            ]);

            assert!(done.pull_opened, "{create}");
            assert!(!done.pull_merged, "a failed {merge} counts for nothing");
            assert!(
                of(&[tool(0, "a", merge, "{}"), result(1, "a", false)]).pull_merged,
                "{merge}"
            );
        }
        for other in ["mcp__t3-code__pull_request_read", "mcp__jira__create_pull_request"] {
            assert!(
                !of(&[tool(0, "a", other, "{}"), result(1, "a", false)]).pull_opened,
                "{other}"
            );
        }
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

    fn turn(model: &str, cache_read: i64, cache_write_5m: i64) -> What {
        What::Turn(Turn {
            model: Some(model.to_owned()),
            input: 5,
            cache_read,
            cache_write_5m,
            ..Turn::default()
        })
    }

    #[test]
    fn a_turn_that_writes_most_of_a_context_that_did_not_shrink_is_a_rebuild() {
        let events = vec![
            Event::new(at(0), turn("claude-sonnet-4", 0, 1_000)),
            Event::new(at(60), turn("claude-sonnet-4", 0, 1_000)),
            Event::new(at(70), turn("gpt-5.5", 0, 995)),
            Event::new(None, turn("claude-sonnet-4", 0, 2_000)),
        ];

        let metrics = of(&events);

        assert_eq!(
            metrics.rebuilds,
            [
                Rebuild {
                    at: at(60),
                    context_tokens: 1_005,
                    cache_write_tokens: 1_000,
                    seconds_since_previous: Some(60),
                },
                Rebuild {
                    at: None,
                    context_tokens: 2_005,
                    cache_write_tokens: 2_000,
                    seconds_since_previous: None,
                },
            ],
            "the first turn builds the cache, and the third sent less than the second"
        );
        assert_eq!(metrics.turns, 4);
        assert!(metrics.last_turn_cost_usd.is_some());
        assert_eq!(metrics.over_200k_share, Some(0.0));
    }

    #[test]
    fn a_large_context_that_is_compacted_and_grows_again_is_large_since_a_later_turn() {
        let large = |turns: &[i64]| {
            let events: Vec<Event> = turns
                .iter()
                .enumerate()
                .map(|(second, &read)| Event::new(at(second as i64), turn("claude-sonnet-4", read, 0)))
                .collect();
            of(&events).large_since_turn
        };

        assert_eq!(large(&[100_000, 150_000]), None);
        assert_eq!(
            large(&[100_000, 250_000, 260_000]),
            Some(2),
            "large since the second turn"
        );
        assert_eq!(large(&[100_000, 250_000, 30_000]), None, "compacted");
        assert_eq!(
            large(&[100_000, 250_000, 30_000, 120_000, 240_000]),
            Some(5),
            "grown past the limit again: another occurrence"
        );
    }

    #[test]
    fn a_compaction_record_ends_a_large_context_even_when_the_next_turn_is_large_again() {
        let large = |second| Event::new(at(second), turn("claude-sonnet-4", 250_000, 0));
        let events = vec![large(0), Event::new(at(1), What::Compaction), large(2)];

        assert_eq!(of(&events).large_since_turn, Some(2));
        assert_eq!(of(&[large(0), large(2)]).large_since_turn, Some(1));
    }

    #[test]
    fn costs_count_only_the_turns_with_a_price() {
        let events = vec![
            Event::new(at(0), turn("claude-haiku-4-5", 1_000_000, 0)),
            Event::new(at(1), turn("claude-haiku-4-5", 199_995, 0)),
            Event::new(at(2), turn("gpt-5.5", 300_000, 0)),
        ];

        let metrics = of(&events);

        assert_eq!(metrics.last_turn_cost_usd, None, "the last turn has no price");
        // 1,000,005 tokens: 0.1 cache read and 5 millionths of input at 1; 200,000: 0.02 and 5.
        let (large, small) = (0.1 + 0.000_005, 0.019_999_5 + 0.000_005);
        assert!((metrics.turn_cost_usd.unwrap() - (large + small) / 2.0).abs() < 1e-12);
        assert!((metrics.over_200k_share.unwrap() - large / (large + small)).abs() < 1e-12);
        assert_eq!(metrics.peak_context_tokens, 1_000_005);
        assert_eq!(of(&[Event::new(at(0), turn("gpt-5.5", 1, 0))]).turn_cost_usd, None);
    }
}
