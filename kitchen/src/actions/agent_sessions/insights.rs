//! What happened in a session (`docs/session-insights.md`): how its time was spent, what it ran
//! with, whether it was tested, where it went in circles. [`of`] is a pure function of the
//! session's events. The index stores its facts as columns of `agent_sessions` and the rest, an
//! [`Insight`], as one JSON document in `agent_session_insights`, redacted; [`SessionInsight`] is
//! both together, as a session's page shows them.

use std::collections::{HashMap, HashSet};

use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use super::commands::{Outcome, Test};
use super::counted::Counted;
use super::edits::{self, Edited, Writes};
use super::metrics::Metrics;
use super::tools::{Output, ToolKind, chars};
use super::{Event, Parsed, Signals, Turn, What, pricing, shown_text, stored_text};
use crate::actions::redact::Redactor;
use crate::models::{AgentSessionInsight, Tested, Via};

/// A longer gap inside model or tool time counts as idle.
pub const IDLE_AFTER_SECONDS: i64 = 30 * 60;
/// This many failures of one call with one error are a loop.
pub const LOOP_FAILURES: i64 = 3;
/// A file read this often is a finding.
pub const REPEATED_READS: i64 = 5;
/// The most points of a session's series.
pub const SERIES_POINTS: usize = 500;
/// The most findings of one kind an insight keeps, the first ones. `loops` counts them all.
const FINDINGS_OF_A_KIND: usize = 20;
/// The most characters of a call or a file name a page shows.
pub const TEXT_CHARS: usize = 300;
/// A longer text is no word for a mode.
const WORD_CHARS: usize = 60;
/// About how many characters a token has.
const CHARS_PER_TOKEN: i64 = 4;

/// The facts of a session people filter or group by, as columns of `agent_sessions`. `None` is
/// what the agent does not record.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub plan_mode: Option<bool>,
    pub cli_version: Option<String>,
    pub model_seconds: Option<i64>,
    pub tool_seconds: Option<i64>,
    pub waiting_seconds: Option<i64>,
    pub interruptions: Option<i64>,
    pub tested: Option<Tested>,
    pub loops: i64,
}

/// What only the session's page shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Insight {
    /// In the order they happened.
    pub findings: Vec<Finding>,
    /// Empty for an agent without turns.
    pub series: Vec<Point>,
    pub added_tokens_estimate: AddedTokens,
}

/// An [`Insight`] as it is stored. A new shape is a new variant; what does not parse is no
/// insight, until the index reads the archive again.
#[derive(Serialize, Deserialize)]
#[serde(tag = "version")]
enum Stored {
    #[serde(rename = "1")]
    V1(Insight),
}

/// A rule that matched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// The time of the event it points at.
    pub at: Option<Timestamp>,
    pub tone: Tone,
    #[serde(flatten)]
    pub kind: FindingKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Good,
    Warn,
    Bad,
}

/// Which rule matched, with the numbers it rests on. `call` and `file` are the session's text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FindingKind {
    /// Points at the failure that made it a loop.
    Loop {
        tool: String,
        call: String,
        failures: i64,
        /// From the first failing call to the last failure.
        seconds: Option<i64>,
        /// Of the turns in that time.
        cost_usd: Option<f64>,
    },
    CacheRebuild {
        context_tokens: i64,
        cache_write_tokens: i64,
        seconds_since_previous: Option<i64>,
        cost_usd: Option<f64>,
    },
    /// Points at the read that made it a finding.
    RepeatedRead {
        file: String,
        reads: i64,
        added_tokens_estimate: i64,
    },
    /// Points at the last edit, or at the test run that failed after it.
    UntestedFinish { tested: Tested, edits_since_test: i64 },
    /// Points at the test run.
    TestedFinish,
    Compaction {
        context_tokens_before: Option<i64>,
        context_tokens_after: Option<i64>,
    },
}

impl FindingKind {
    fn tone(&self) -> Tone {
        match self {
            Self::Loop { .. } | Self::UntestedFinish { .. } => Tone::Bad,
            Self::CacheRebuild { .. } | Self::RepeatedRead { .. } | Self::Compaction { .. } => Tone::Warn,
            Self::TestedFinish => Tone::Good,
        }
    }

    fn at(self, at: Option<Timestamp>) -> Finding {
        Finding {
            at,
            tone: self.tone(),
            kind: self,
        }
    }
}

/// One turn, or several one after another when a session has more than [`SERIES_POINTS`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// The time and context of the turn with the largest context.
    pub at: Option<Timestamp>,
    pub context_tokens: i64,
    /// Of all its turns; `None` when one of them has no price.
    pub cost_usd: Option<f64>,
    pub turns: i64,
}

/// Tokens added to the context over the session, by where they came from. Estimates, from the
/// length of the texts: no agent records them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedTokens {
    pub shell_output: i64,
    pub file_reads: i64,
    pub other_tools: i64,
    /// Replies and what the agent sent its tools; not its thoughts.
    pub agent_text: i64,
    pub prompts: i64,
}

/// What happened in the session `parsed`, whose numbers are `metrics`. The texts in it are not
/// redacted yet: [`Insight::redacted`].
pub fn of(parsed: &Parsed, metrics: &Metrics) -> (Facts, Insight) {
    let events = ordered(&parsed.events);
    let turns: Vec<(Option<Timestamp>, &Turn)> = events
        .iter()
        .filter_map(|event| match &event.what {
            What::Turn(turn) => Some((event.at, turn)),
            _ => None,
        })
        .collect();
    let time = TimeSplit::of(&events, parsed.signals);
    let loops = loops(&events, &turns);
    let (tested, finish) = tested(&events, parsed.directory.as_deref());
    let mut facts = Facts {
        model_seconds: time.as_ref().map(|time| time.model),
        tool_seconds: time.as_ref().map(|time| time.tool),
        waiting_seconds: time.as_ref().and_then(|time| time.waiting),
        interruptions: parsed.signals.interruptions.then(|| interruptions(&events)),
        tested,
        loops: i64::try_from(loops.len()).unwrap_or(i64::MAX),
        ..Facts::default()
    };
    for event in &events {
        match &event.what {
            What::Effort(word) => facts.effort = Some(word.clone()),
            What::Permission(word) => facts.permission_mode = Some(word.clone()),
            What::Version(word) => facts.cli_version = Some(word.clone()),
            What::Plan(plan) => facts.plan_mode = Some(facts.plan_mode == Some(true) || *plan),
            _ => {}
        }
    }

    let mut findings: Vec<Finding> = [
        loops,
        rebuilds(metrics, &turns),
        repeated_reads(&events),
        compactions(&events),
        finish.into_iter().collect(),
    ]
    .into_iter()
    .flat_map(|of_a_kind| of_a_kind.into_iter().take(FINDINGS_OF_A_KIND))
    .collect();
    findings.sort_by_key(|finding| finding.at);

    let insight = Insight {
        findings,
        series: series(&turns),
        added_tokens_estimate: added_tokens(&events),
    };

    (facts, insight)
}

/// The events by time. One without a time stays after the one before it, and events of one time
/// keep the order the parser gave them.
pub(super) fn ordered(events: &[Event]) -> Vec<&Event> {
    let mut last = None;
    let mut timed: Vec<(Option<Timestamp>, &Event)> = events
        .iter()
        .map(|event| {
            last = event.at.or(last);
            (last, event)
        })
        .collect();
    timed.sort_by_key(|(at, _)| *at);

    timed.into_iter().map(|(_, event)| event).collect()
}

struct TimeSplit {
    model: i64,
    tool: i64,
    waiting: Option<i64>,
}

impl TimeSplit {
    /// Goes from record to record: the time between two is what the session was doing after the
    /// first. A question to a person is waiting even while a tool runs; a running tool is tool
    /// time however many run; else the model works, until its turn ends. After that, only a
    /// prompt says that the time before it was spent waiting for a person: an agent that goes on
    /// by itself waited for a background task.
    fn of(events: &[&Event], signals: Signals) -> Option<Self> {
        let events: Vec<(Timestamp, &What)> = events
            .iter()
            .filter(|event| {
                matches!(
                    event.what,
                    What::Prompt(_)
                        | What::Said { .. }
                        | What::Tool { .. }
                        | What::Result { .. }
                        | What::Question { .. }
                        | What::TurnEnd
                        | What::Interrupted
                )
            })
            .filter_map(|event| Some((event.at?, &event.what)))
            .collect();
        if !signals.spans || events.is_empty() {
            return None;
        }

        let (mut model, mut tool, mut waiting) = (0, 0, 0);
        let mut tools: HashSet<&str> = HashSet::new();
        let mut questions: HashSet<&str> = HashSet::new();
        let mut ended = false;
        // Where each call ends: one that never does stops with the turn a prompt starts.
        let ends: HashMap<&str, usize> = events
            .iter()
            .enumerate()
            .filter_map(|(index, (_, what))| match what {
                What::Result { id, .. } => Some((id.as_str(), index)),
                _ => None,
            })
            .collect();
        for (index, (at, what)) in events.iter().enumerate() {
            match what {
                What::Prompt(_) => {
                    ended = false;
                    questions.clear();
                    tools.retain(|id| ends.get(id).is_some_and(|end| *end > index));
                }
                What::Said { .. } => ended = false,
                What::Tool { id, kind, .. } => {
                    ended = false;
                    match kind {
                        ToolKind::Question => questions.insert(id),
                        _ => tools.insert(id),
                    };
                }
                What::Question { id } => {
                    questions.insert(id);
                }
                What::Result { id, .. } => {
                    tools.remove(id.as_str());
                    questions.remove(id.as_str());
                }
                What::TurnEnd | What::Interrupted => {
                    ended = true;
                    tools.clear();
                    questions.clear();
                }
                _ => {}
            }
            let Some((next_at, next)) = events.get(index + 1) else {
                break;
            };
            let gap = next_at.as_millisecond() - at.as_millisecond();
            let prompted = matches!(next, What::Prompt(_));
            if !questions.is_empty() {
                waiting += gap;
            } else if ended {
                if prompted {
                    waiting += gap;
                }
            } else if gap > IDLE_AFTER_SECONDS * 1000 || (prompted && !signals.turn_ends) {
                // Idle. Without a record of its end, the turn may have been over before a prompt.
            } else if !tools.is_empty() {
                tool += gap;
            } else {
                model += gap;
            }
        }

        Some(Self {
            model: model / 1000,
            tool: tool / 1000,
            waiting: signals.turn_ends.then_some(waiting / 1000),
        })
    }
}

/// The turns a person cut off. Claude Code can write an interrupt twice, for the tool and for the
/// turn, with nothing between.
fn interruptions(events: &[&Event]) -> i64 {
    let mut count = 0;
    let mut cut = false;
    for event in events {
        match event.what {
            What::Interrupted if !cut => {
                count += 1;
                cut = true;
            }
            What::Prompt(_) | What::Said { .. } | What::Tool { .. } => cut = false,
            _ => {}
        }
    }

    count
}

/// The failures of one call in a row.
struct Failures<'a> {
    error: &'a str,
    count: i64,
    since: Option<Timestamp>,
    /// Which of the loops it is, once it is one.
    found: Option<usize>,
}

/// Runs of the same call failing with the same error, no commit and no success of it between.
fn loops(events: &[&Event], turns: &[(Option<Timestamp>, &Turn)]) -> Vec<Finding> {
    let mut calls: HashMap<&str, &Event> = HashMap::new();
    let mut failing: HashMap<u64, Failures> = HashMap::new();
    let mut found: Vec<Finding> = Vec::new();
    for event in events {
        match &event.what {
            What::Tool { id, .. } => {
                calls.insert(id, event);
            }
            What::Result { id, error, output } => {
                let Some(Event {
                    at: called_at,
                    what:
                        What::Tool {
                            identity,
                            name,
                            input,
                            outcomes,
                            ..
                        },
                }) = calls.get(id.as_str())
                else {
                    continue;
                };
                let Some(error) = error else {
                    if output.succeeded() {
                        failing.remove(identity);
                        if outcomes.contains(&Outcome::Commit) {
                            failing.clear();
                        }
                    }
                    continue;
                };
                let run = failing
                    .entry(*identity)
                    .and_modify(|run| {
                        if run.error == error {
                            run.count += 1;
                        } else {
                            *run = Failures {
                                error,
                                count: 1,
                                since: *called_at,
                                found: None,
                            };
                        }
                    })
                    .or_insert(Failures {
                        error,
                        count: 1,
                        since: *called_at,
                        found: None,
                    });
                if run.count < LOOP_FAILURES {
                    continue;
                }
                let kind = FindingKind::Loop {
                    tool: name.to_owned(),
                    call: input.to_owned(),
                    failures: run.count,
                    seconds: seconds_between(run.since, event.at),
                    cost_usd: cost_between(turns, run.since, event.at),
                };
                match run.found {
                    Some(index) => found[index].kind = kind,
                    None => {
                        run.found = Some(found.len());
                        found.push(kind.at(event.at));
                    }
                }
            }
            _ => {}
        }
    }

    found
}

fn seconds_between(from: Option<Timestamp>, to: Option<Timestamp>) -> Option<i64> {
    Some((to?.as_second() - from?.as_second()).max(0))
}

/// What the turns from `from` to `to` cost; `None` without a turn, or when one has no price.
fn cost_between(turns: &[(Option<Timestamp>, &Turn)], from: Option<Timestamp>, to: Option<Timestamp>) -> Option<f64> {
    let (from, to) = (from?, to?);
    let mut costs = turns
        .iter()
        .filter(|(at, _)| at.is_some_and(|at| from <= at && at <= to))
        .map(|(_, turn)| pricing::turn_cost(turn))
        .peekable();
    costs.peek()?;

    costs.sum()
}

fn rebuilds(metrics: &Metrics, turns: &[(Option<Timestamp>, &Turn)]) -> Vec<Finding> {
    metrics
        .rebuilds
        .iter()
        .map(|rebuild| {
            FindingKind::CacheRebuild {
                context_tokens: rebuild.context_tokens,
                cache_write_tokens: rebuild.cache_write_tokens,
                seconds_since_previous: rebuild.seconds_since_previous,
                cost_usd: turns
                    .iter()
                    .find(|(at, turn)| *at == rebuild.at && turn.context() == rebuild.context_tokens)
                    .and_then(|(_, turn)| pricing::turn_cost(turn)),
            }
            .at(rebuild.at)
        })
        .collect()
}

fn repeated_reads(events: &[&Event]) -> Vec<Finding> {
    struct Reads {
        count: i64,
        chars: i64,
        at: Option<Timestamp>,
    }
    let mut paths: HashMap<&str, &str> = HashMap::new();
    let mut reads: HashMap<&str, Reads> = HashMap::new();
    for event in events {
        match &event.what {
            What::Tool {
                id,
                kind: ToolKind::Read { file: path, .. },
                ..
            } => {
                paths.insert(id, path);
            }
            What::Result {
                id,
                error: None,
                output,
            } => {
                let Some(&path) = paths.get(id.as_str()) else {
                    continue;
                };
                let read = reads.entry(path).or_insert(Reads {
                    count: 0,
                    chars: 0,
                    at: None,
                });
                read.count += 1;
                read.chars += output.chars;
                if read.count == REPEATED_READS {
                    read.at = event.at;
                }
            }
            _ => {}
        }
    }
    let mut found: Vec<Finding> = reads
        .into_iter()
        .filter(|(_, read)| read.count >= REPEATED_READS)
        .map(|(file, read)| {
            FindingKind::RepeatedRead {
                file: file.to_owned(),
                reads: read.count,
                added_tokens_estimate: tokens(read.chars),
            }
            .at(read.at)
        })
        .collect();
    found.sort_by_key(|finding| finding.at);

    found
}

/// The newest call that ran tests, or may have.
struct TestRun<'a> {
    id: &'a str,
    at: Option<Timestamp>,
    /// `None` when its line can tell nothing of its tests.
    test: Option<&'a Test>,
    /// `None` while nothing settles how it ended.
    passed: Option<bool>,
    /// A runner certainly ran.
    ran: bool,
    /// Whether it ended well, once it ended.
    ended: Option<bool>,
    /// The file Claude Code writes the output of the whole line to.
    printed: Option<&'a str>,
    /// Later calls that name a file its output is in, and which of them show the end of it, or all from
    /// its start.
    readers: HashMap<&'a str, Option<(&'a str, bool)>>,
}

impl<'a> TestRun<'a> {
    fn new(id: &'a str, at: Option<Timestamp>, test: Option<&'a Test>) -> Self {
        Self {
            id,
            at,
            test,
            passed: None,
            ran: false,
            ended: None,
            printed: None,
            readers: HashMap::new(),
        }
    }

    /// Notes what `what` says of how the run ended.
    fn note(&mut self, what: &'a What) {
        let Some(test) = self.test.filter(|_| self.passed.is_none()) else {
            return;
        };
        match what {
            What::Tool { id, kind, input, .. } => {
                let mut files = test.files.iter().map(String::as_str).chain(self.printed);
                if !files.any(|file| input.contains(file)) {
                    return;
                }
                let shows = match kind {
                    ToolKind::Shell(line) => line.shows.as_deref().map(|file| (file, true)),
                    ToolKind::Read { file } => Some((file.as_str(), false)),
                    _ => None,
                };
                self.readers.insert(id, shows);
            }
            What::Result { id, output, .. } | What::Finished { id, output } if id == self.id => {
                self.printed = self.printed.or(output.file.as_deref());
                let seen = matches!(what, What::Result { .. }) || output.chars > 0;
                let still = !seen && self.ran && !matches!(output.exit, Some(126 | 127));
                self.ran = still || test.ran(output, seen);
                if !output.running {
                    self.ended = Some(output.succeeded());
                    self.passed = test.passed(output);
                }
            }
            What::Result { id, output, .. } => {
                let Some(shows) = self.readers.get(id.as_str()) else {
                    return;
                };
                self.ran &= !test.denies_a_run(output);
                if let (Some(well), Some((file, end))) = (self.ended, shows) {
                    let written = test.files.iter().any(|written| written == file);
                    if written || self.printed == Some(file) {
                        self.passed = test
                            .shown(output, written || test.own_output)
                            .filter(|passed| !passed || (well && *end));
                    }
                }
            }
            _ => {}
        }
    }

    /// Whether a runner certainly ran, now that no later look at its output is waited for.
    fn surely_ran(&self) -> bool {
        self.passed.is_some() || (self.ran && self.test.is_some_and(|test| test.files.is_empty()))
    }
}

/// What a session's calls say of its tests, up to one of them.
#[derive(Default)]
struct Testing<'a> {
    /// The time of the last call of an edit tool, and how many came since a test run.
    edited_at: Option<Option<Timestamp>>,
    edits_since_test: i64,
    /// Something edited code, or likely did.
    edited: bool,
    run: Option<TestRun<'a>>,
    /// A runner certainly ran since the last edit, in a call before `run`.
    ran: bool,
    /// Code elsewhere changed after the run, which may have covered it.
    stale: bool,
    /// A call since the last edit is not certain to have run no test, or the last edit is not certain.
    doubt: bool,
}

impl<'a> Testing<'a> {
    fn edit(&mut self, at: Option<Timestamp>, kind: Edited) {
        match kind {
            Edited::Code => {
                *self = Self {
                    edited_at: Some(at),
                    edits_since_test: self.edits_since_test + 1,
                    edited: true,
                    ..Self::default()
                };
            }
            Edited::Elsewhere => (self.stale, self.ran) = (true, false),
            Edited::NoCode => {}
        }
    }

    /// What was tested before may not be what is there now.
    fn forget_runs(&mut self) {
        self.doubt |= self.run.is_some() || self.ran;
        (self.run, self.ran) = (None, false);
    }

    /// What a command line likely wrote.
    fn wrote(&mut self, writes: &Writes, from: Option<&str>, directory: Option<&str>) {
        if writes.anything {
            self.forget_runs();
        }
        if writes.files.is_empty() {
            return;
        }
        let files: Vec<String> = writes.files.iter().map(|file| edits::resolved(file, from)).collect();
        match edits::edited(&files, directory) {
            Edited::Code => {
                self.forget_runs();
                self.edited = true;
            }
            kind => self.edit(None, kind),
        }
    }

    fn tests(&mut self, run: TestRun<'a>) {
        self.ran |= self.run.as_ref().is_some_and(TestRun::surely_ran);
        (self.run, self.stale, self.edits_since_test) = (Some(run), false, 0);
    }

    fn answer(&self) -> Option<(Tested, Option<Timestamp>)> {
        if !self.edited {
            return None;
        }
        match &self.run {
            Some(_) if self.stale => None,
            Some(TestRun {
                passed: Some(passed),
                at,
                ..
            }) => Some((if *passed { Tested::Passed } else { Tested::Failed }, *at)),
            Some(run) => (self.ran || run.ran).then_some((Tested::Ran, run.at)),
            None if self.doubt => None,
            None => Some((Tested::NotRun, self.edited_at?)),
        }
    }
}

/// How each call that ran tests, or may have, ended, by the call's id. `None` when the record does
/// not settle whether it ran them. What a later call shows of its output counts until the next run.
pub(super) fn test_runs<'a>(events: &[&'a Event]) -> HashMap<&'a str, Option<Tested>> {
    let result = |run: TestRun<'a>| {
        let ended = run
            .passed
            .map(|passed| if passed { Tested::Passed } else { Tested::Failed });
        (run.id, ended.or(run.ran.then_some(Tested::Ran)))
    };
    let mut found = HashMap::new();
    let mut newest: Option<TestRun> = None;
    for event in events {
        if let Some(run) = &mut newest {
            run.note(&event.what);
        }
        if let What::Tool {
            id,
            kind: ToolKind::Shell(line),
            ..
        } = &event.what
            && (line.test.is_some() || line.may_test)
        {
            found.extend(
                newest
                    .replace(TestRun::new(id, event.at, line.test.as_ref()))
                    .map(result),
            );
        }
    }
    found.extend(newest.map(result));

    found
}

/// The last test run after the last edit of code, and the finding it makes. `None` without such an
/// edit, and when the record does not settle whether tests ran.
fn tested(events: &[&Event], directory: Option<&str>) -> (Option<Tested>, Option<Finding>) {
    let results: HashMap<&str, (bool, &Output)> = events
        .iter()
        .filter_map(|event| match &event.what {
            What::Result { id, error, output } => Some((id.as_str(), (error.is_some(), output))),
            _ => None,
        })
        .collect();
    let mut testing = Testing::default();
    // An agent whose record does not say where a call is made may have left its directory.
    let mut left = false;
    for event in events {
        if let Some(run) = &mut testing.run {
            run.note(&event.what);
        }
        let What::Tool { id, kind, files, .. } = &event.what else {
            continue;
        };
        let result = results.get(id.as_str());
        if result.is_some_and(|(_, output)| output.refused) {
            continue;
        }
        let failed = result.is_some_and(|(failed, _)| *failed);
        let line = match kind {
            ToolKind::Shell(line) => line,
            _ => {
                if *kind == ToolKind::Edit && !failed {
                    testing.edit(event.at, edits::edited(files, directory));
                }
                testing.doubt |= *kind == ToolKind::Unsure;
                continue;
            }
        };
        if line.patches {
            // A line that failed may have done so after its patch.
            let kind = edits::edited(files, directory);
            if !failed {
                testing.edit(event.at, kind);
            } else if kind == Edited::Code {
                testing.forget_runs();
            }
        }
        let from = line.directory.as_deref().or(directory);
        testing.wrote(&line.before, from, directory);
        if line.test.is_some() || line.may_test {
            let here = |test: &&Test| {
                test.is_inside(from, directory) && (!left || line.directory.is_some() || test.goes_by_itself())
            };
            testing.tests(TestRun::new(id, event.at, line.test.as_ref().filter(here)));
            testing.wrote(&line.after, from, directory);
        } else if !line.patches {
            // The words of a patch are no command's.
            testing.doubt |= !line.no_test || result.is_some_and(|(_, output)| output.report.is_of_tests());
        }
        if let Some(place) = &line.leaves {
            let inside = edits::is_inside(&edits::resolved(place, from), directory);
            left = !inside || (left && !place.starts_with(['/', '~']));
        }
    }
    let Some((tested, at)) = testing.answer() else {
        return (None, None);
    };
    let kind = match tested {
        Tested::Passed => FindingKind::TestedFinish,
        Tested::Failed | Tested::NotRun => FindingKind::UntestedFinish {
            tested,
            edits_since_test: testing.edits_since_test,
        },
        Tested::Ran => return (Some(tested), None),
    };

    (Some(tested), Some(kind.at(at)))
}

/// Each compaction once: Claude Code writes a boundary and a summary, Codex can write two records.
fn compactions(events: &[&Event]) -> Vec<Finding> {
    let mut found: Vec<Finding> = Vec::new();
    let mut context = None;
    // The compaction is the newest thing that happened, or no turn came after it yet.
    let (mut just_now, mut awaits_turn) = (false, false);
    for event in events {
        match &event.what {
            What::Compaction if !just_now => {
                found.push(
                    FindingKind::Compaction {
                        context_tokens_before: context,
                        context_tokens_after: None,
                    }
                    .at(event.at),
                );
                (just_now, awaits_turn) = (true, true);
            }
            What::Turn(turn) => {
                context = Some(turn.context());
                if awaits_turn
                    && let Some(Finding {
                        kind:
                            FindingKind::Compaction {
                                context_tokens_after, ..
                            },
                        ..
                    }) = found.last_mut()
                {
                    *context_tokens_after = context;
                }
                (just_now, awaits_turn) = (false, false);
            }
            What::Prompt(_) | What::Said { .. } | What::Tool { .. } => just_now = false,
            _ => {}
        }
    }

    found
}

fn series(turns: &[(Option<Timestamp>, &Turn)]) -> Vec<Point> {
    if turns.is_empty() {
        return Vec::new();
    }
    turns
        .chunks(turns.len().div_ceil(SERIES_POINTS))
        .filter_map(|chunk| {
            let (at, largest) = chunk.iter().max_by_key(|(_, turn)| turn.context())?;

            Some(Point {
                at: *at,
                context_tokens: largest.context(),
                cost_usd: chunk.iter().map(|(_, turn)| pricing::turn_cost(turn)).sum(),
                turns: i64::try_from(chunk.len()).unwrap_or(i64::MAX),
            })
        })
        .collect()
}

fn added_tokens(events: &[&Event]) -> AddedTokens {
    let mut kinds: HashMap<&str, &ToolKind> = HashMap::new();
    let mut added = AddedTokens::default();
    for event in events {
        match &event.what {
            What::Prompt(text) => added.prompts += chars(text),
            What::Said { chars } => added.agent_text += chars,
            What::Tool { id, kind, chars, .. } => {
                added.agent_text += chars;
                kinds.insert(id, kind);
            }
            What::Result { id, output, .. } => {
                *match kinds.get(id.as_str()) {
                    Some(ToolKind::Shell(_)) => &mut added.shell_output,
                    Some(ToolKind::Read { .. }) => &mut added.file_reads,
                    _ => &mut added.other_tools,
                } += output.chars;
            }
            _ => {}
        }
    }

    AddedTokens {
        shell_output: tokens(added.shell_output),
        file_reads: tokens(added.file_reads),
        other_tools: tokens(added.other_tools),
        agent_text: tokens(added.agent_text),
        prompts: tokens(added.prompts),
    }
}

fn tokens(chars: i64) -> i64 {
    (chars + CHARS_PER_TOKEN - 1) / CHARS_PER_TOKEN
}

impl Facts {
    /// The agent's own words are the Box's text like any other: redacted, and left out when they
    /// are no word.
    pub fn redacted(self, known: &Redactor) -> Self {
        let word = |word: Option<String>| {
            word.map(|word| known.text(&word))
                .filter(|word| word.chars().count() <= WORD_CHARS)
        };

        Self {
            effort: word(self.effort),
            permission_mode: word(self.permission_mode),
            cli_version: word(self.cli_version),
            ..self
        }
    }
}

impl Insight {
    /// As it is stored: every text redacted and none cut ([`stored_text`]).
    pub fn redacted(self, known: &Redactor) -> Self {
        self.with_texts(|text| stored_text(known, text))
    }

    /// As a page shows it: every text redacted again, then cut.
    pub fn shown(self, known: &Redactor) -> Self {
        self.with_texts(|text| shown_text(known, text, TEXT_CHARS))
    }

    fn with_texts(mut self, change: impl Fn(&str) -> String) -> Self {
        for finding in &mut self.findings {
            match &mut finding.kind {
                FindingKind::Loop { tool, call, .. } => {
                    *tool = change(tool);
                    *call = change(call);
                }
                FindingKind::RepeatedRead { file, .. } => *file = change(file),
                FindingKind::CacheRebuild { .. }
                | FindingKind::UntestedFinish { .. }
                | FindingKind::TestedFinish
                | FindingKind::Compaction { .. } => {}
            }
        }

        self
    }

    /// What the turns cost by list prices; `None` without a turn, or when one has no price.
    pub fn estimated_cost(&self) -> Option<f64> {
        if self.series.is_empty() {
            return None;
        }

        self.series.iter().map(|point| point.cost_usd).sum()
    }

    pub fn to_stored(&self) -> laravel::Result<String> {
        Ok(serde_json::to_string(&Stored::V1(self.clone()))?)
    }

    /// `None` for a document this Kitchen does not read.
    pub fn from_stored(document: &str) -> Option<Self> {
        match serde_json::from_str(document).ok()? {
            Stored::V1(insight) => Some(insight),
        }
    }
}

/// A session's insight as its page shows it, `None` where the agent records nothing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionInsight {
    pub via: Via,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub plan_mode: Option<bool>,
    pub cli_version: Option<String>,
    pub model_seconds: Option<i64>,
    pub tool_seconds: Option<i64>,
    pub waiting_seconds: Option<i64>,
    /// The rest of the duration; `None` when one of the others is.
    pub idle_seconds: Option<i64>,
    pub interruptions: Option<i64>,
    pub tested: Option<Tested>,
    pub loops: i64,
    /// Of the session's own turns, from list prices; `None` when one of them has no price.
    pub estimated_cost_usd: Option<f64>,
    #[serde(flatten)]
    pub insight: Insight,
}

/// The insight of a session and of the T3 thread on it, redacted again. `None` until an index that
/// knows insights has read its archive.
pub async fn shown(counted: &Counted, known: &Redactor) -> laravel::Result<Option<SessionInsight>> {
    let session = &counted.session;
    let Some(via) = counted.via() else {
        return Ok(None);
    };
    let Some(insight) = of_sessions(&[session.id]).await?.remove(&session.id) else {
        return Ok(None);
    };
    let word = |word: Option<String>| word.map(|word| known.text(&word));
    let working = session.model_seconds.zip(session.tool_seconds);
    let rest = |waiting: i64| working.map(|(model, tool)| session.duration_seconds - model - tool - waiting);
    // A thread can have run on another session before this one: its wait is then not this
    // session's. The rows are cut to whole seconds, so a session's own times can miss by some.
    let waiting = session.waiting_seconds.or_else(|| {
        counted
            .waiting_seconds()
            .filter(|&waiting| rest(waiting).is_some_and(|rest| rest >= 0))
    });

    Ok(Some(SessionInsight {
        via,
        effort: word(counted.effort()),
        permission_mode: word(counted.permission_mode()),
        plan_mode: counted.plan_mode(),
        cli_version: word(session.cli_version.clone()),
        model_seconds: session.model_seconds,
        tool_seconds: session.tool_seconds,
        waiting_seconds: waiting,
        idle_seconds: waiting.and_then(rest).map(|idle| idle.max(0)),
        interruptions: counted.interruptions(),
        tested: counted.tested(),
        loops: session.loops.unwrap_or(0),
        estimated_cost_usd: insight.estimated_cost(),
        insight: insight.shown(known),
    }))
}

/// The stored insights of these sessions, by session. One this Kitchen cannot read is left out.
pub async fn of_sessions(ids: &[u64]) -> laravel::Result<HashMap<u64, Insight>> {
    Ok(AgentSessionInsight::query()
        .filter(AgentSessionInsight::agent_session_id.is_in(ids))
        .get()
        .await?
        .into_iter()
        .filter_map(|stored| Some((stored.agent_session_id, Insight::from_stored(&stored.document)?)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::agent_sessions::metrics;
    use crate::models::Agent;

    fn at(second: i64) -> Option<Timestamp> {
        Some(Timestamp::from_second(1_800_000_000 + second).unwrap())
    }

    /// One call from its start to its end, with the text it gave.
    fn call(from: i64, to: i64, name: &str, input: &str, failed: bool, text: &str) -> [Event; 2] {
        let id = format!("{name}-{from}");

        [
            Event::new(
                at(from),
                What::tool(&id, name, input.to_owned(), &serde_json::Value::Null),
            ),
            Event::new(at(to), What::result(&id, failed, (!failed).then_some(0), text)),
        ]
    }

    fn known(events: Vec<Event>) -> (Facts, Insight) {
        let parsed = Parsed {
            agent: Agent::Claude,
            key: "s".to_owned(),
            parent_key: None,
            member: "s".to_owned(),
            title: None,
            events,
            native_key: None,
            ran_on: Vec::new(),
            directory: None,
            signals: Signals {
                spans: true,
                turn_ends: true,
                interruptions: true,
            },
        };

        of(&parsed, &metrics::of(&parsed.events))
    }

    fn failing_test(from: i64) -> [Event; 2] {
        call(from, from + 5, "Bash", "cargo test", true, "expected 200, got 404")
    }

    #[test]
    fn three_failures_alike_are_a_loop_and_a_commit_between_breaks_it() {
        let commit = || call(30, 31, "Bash", "git commit -am wip", false, "");
        let looped = known([failing_test(0), failing_test(10), failing_test(20), failing_test(40)].concat());
        let broken = known([failing_test(0), failing_test(10), commit(), failing_test(40)].concat());

        assert_eq!(looped.0.loops, 1, "a fourth failure is the same loop");
        assert_eq!(
            looped.1.findings,
            [FindingKind::Loop {
                tool: "Bash".into(),
                call: "cargo test".into(),
                failures: 4,
                seconds: Some(45),
                cost_usd: None,
            }
            .at(at(25))]
        );
        assert_eq!((broken.0.loops, broken.1.findings), (0, Vec::new()));
    }

    #[test]
    fn another_error_or_a_success_of_the_call_starts_the_count_again() {
        let other = || call(20, 25, "Bash", "cargo test", true, "expected 200, got 500");
        let passed = || call(20, 25, "Bash", "cargo test", false, "ok");

        for between in [other(), passed()] {
            let events = [
                failing_test(0),
                failing_test(10),
                between,
                failing_test(30),
                failing_test(40),
            ]
            .concat();
            assert_eq!(known(events).0.loops, 0);
        }
    }

    #[test]
    fn tested_is_the_last_test_run_after_the_last_edit() {
        const OK: &str = "test result: ok. 2 passed; 0 failed";
        let edit = |second| call(second, second, "Edit", "/work/a.rs", false, "");
        let test = |second, failed, text| call(second, second + 1, "Bash", "cargo test | tail", failed, text);
        let tested = |calls: &[[Event; 2]]| known(calls.concat()).0.tested;

        assert_eq!(tested(&[test(0, false, "ok")]), None, "nothing was edited");
        assert_eq!(tested(&[edit(0), test(5, false, OK)]), Some(Tested::Passed));
        assert_eq!(
            tested(&[edit(0), test(5, false, "")]),
            Some(Tested::Ran),
            "the exit code is tail's"
        );
        assert_eq!(
            tested(&[edit(0), test(5, false, "test result: FAILED. 1 passed; 1 failed")]),
            Some(Tested::Failed),
            "the pipe hides the exit code, not the text"
        );
        assert_eq!(tested(&[edit(0), test(5, false, OK), edit(9)]), Some(Tested::NotRun));
        assert_eq!(
            tested(&[
                edit(0),
                test(5, false, OK),
                call(9, 9, "Edit", "/work/a.rs", true, "no match")
            ]),
            Some(Tested::Passed),
            "a failed edit changed nothing"
        );
        assert_eq!(
            tested(&[edit(0), test(5, false, "Command running in background with ID: b1.")]),
            Some(Tested::Ran),
            "how it ended is not known"
        );
    }

    #[test]
    fn a_file_read_five_times_is_a_finding() {
        let read = |second| call(second, second, "Read", "/work/a.rs", false, "12345678");
        let reads = |count: i64| known((0..count).flat_map(read).collect()).1;

        assert!(reads(4).findings.is_empty());
        assert_eq!(
            reads(6).findings,
            [FindingKind::RepeatedRead {
                file: "/work/a.rs".into(),
                reads: 6,
                added_tokens_estimate: 12,
            }
            .at(at(4))]
        );
        assert_eq!(reads(6).added_tokens_estimate.file_reads, 12);
    }

    #[test]
    fn a_long_series_is_capped_and_keeps_its_peak_and_its_cost() {
        let turns = |count: i64| {
            (0..count)
                .map(|n| {
                    Event::new(
                        at(n),
                        What::Turn(Turn {
                            model: Some("claude-opus-5-5".into()),
                            input: if n == 777 { 1_000_000 } else { 1_000 },
                            ..Turn::default()
                        }),
                    )
                })
                .collect::<Vec<_>>()
        };
        let series = known(turns(1_201)).1.series;

        assert!(series.len() <= SERIES_POINTS);
        assert_eq!(series.iter().map(|point| point.turns).sum::<i64>(), 1_201);
        let peak = series.iter().max_by_key(|point| point.context_tokens).unwrap();
        assert_eq!((peak.at, peak.context_tokens), (at(777), 1_000_000));
        let cost: f64 = series.iter().filter_map(|point| point.cost_usd).sum();
        assert!((cost - 4.0 * 2.2).abs() < 1e-6);
        assert_eq!(known(turns(500)).1.series.len(), 500);
    }

    #[test]
    fn an_insight_survives_its_storage_and_an_unknown_version_is_none() {
        let insight = known([failing_test(0), failing_test(10), failing_test(20)].concat()).1;

        assert_eq!(
            Insight::from_stored(&insight.to_stored().unwrap()),
            Some(insight.clone())
        );
        assert_eq!(Insight::from_stored(r#"{"version":"99","findings":[]}"#), None);
        assert_eq!(Insight::from_stored("not json"), None);
    }

    #[test]
    fn a_call_is_cut_only_when_it_is_shown() {
        let secret = "s3cr3t-value-that-is-long";
        let input = format!("{}{secret}", "x".repeat(TEXT_CHARS - 5));
        let failing = |second| call(second, second, "Bash", &input, true, "no");
        let stored = known([failing(0), failing(1), failing(2)].concat())
            .1
            .redacted(&Redactor::shapes());
        let call = |insight: Insight| match insight.findings.into_iter().next() {
            Some(Finding {
                kind: FindingKind::Loop { call, .. },
                ..
            }) => call,
            other => panic!("not a loop: {other:?}"),
        };

        assert_eq!(
            call(stored.clone()),
            input,
            "the whole call, so a value learned later is found"
        );
        let shown = call(stored.shown(&Redactor::knowing([secret.to_owned()])));
        assert!(!shown.contains("s3cr"), "{shown}");
        assert_eq!(shown.chars().count(), TEXT_CHARS);
    }
}
