//! What the agents on the running Boxes do (#423): tokens, tool calls, errors and the newest
//! prompt and tool call. The usage sampler runs `activity.py` on each running Box in the same
//! scheduled run and keeps an hour of samples; the Box list reads only the samples, so no page
//! waits for or fails on a Box.

use std::collections::BTreeMap;

use futures_util::{StreamExt, stream};
use laravel::model::{row, update};
use laravel::time::{Timestamp, ToSpan};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::actions::box_usage::{self, HISTORY, History, STALE_AFTER};
use crate::actions::redact::Redactor;
use crate::actions::sc;
use crate::models::{BoxActivitySample, BoxRecord};

/// The script that reads the agents' files on a Box and prints one [`Reading`].
const SCRIPT: &str = include_str!("activity.py");
/// How many Boxes are read at once.
const CONCURRENT: usize = 8;
/// `TEXT_LIMIT` of `activity.py`: a text this long was cut on the Box, perhaps inside a secret.
const SENT_CHARS: usize = 4000;
/// The most of a prompt or a tool call's text that is kept, after redaction.
const TEXT_CHARS: usize = 300;
/// A thread's title, after redaction.
const THREAD_TITLE_CHARS: usize = 120;
const TOOL_NAME_CHARS: usize = 100;

/// What the Box list shows of the agents on a Box.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoxActivity {
    /// Oldest first, about one a minute for the last hour.
    pub points: Vec<ActivityPoint>,
    /// What the agents did over the stored hour.
    pub hour: HourActivity,
    /// Since the Box was made, earlier Launches of it included.
    pub total: TotalActivity,
    pub last_prompt: Option<LastPrompt>,
    pub last_tool: Option<LastTool>,
    pub sampled_at: Timestamp,
    /// The newest sample is older than `STALE_AFTER`: reading the Box has failed since.
    pub stale: bool,
}

/// What happened between a sample and the one before it. `None` for the first sample, for no
/// time between them, or where the counter went down (the agents' files were removed).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivityPoint {
    pub at: Timestamp,
    pub tokens: Option<i64>,
    pub tool_calls: Option<i64>,
    pub tool_errors: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct HourActivity {
    pub tokens: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub prompts: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TotalActivity {
    #[serde(flatten)]
    pub counters: Counters,
    pub agents: BTreeMap<String, AgentTokens>,
}

/// The cumulative counters of one sample.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counters {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub prompts: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTokens {
    pub input: i64,
    pub output: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastPrompt {
    pub at: Timestamp,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastTool {
    pub at: Timestamp,
    pub kind: String,
    pub text: String,
    pub failed: bool,
}

/// One stored sample of a Box, as the reading works with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    pub sampled_at: Timestamp,
    pub counters: Counters,
    pub agents: BTreeMap<String, AgentTokens>,
    pub last_prompt: Option<LastPrompt>,
    pub last_tool: Option<LastTool>,
}

/// Cumulative tokens of one model of one agent. `input` includes the cached part.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelTokens {
    pub input: i64,
    pub output: i64,
    pub cached: i64,
}

/// Agent, then model.
pub type Models = BTreeMap<String, BTreeMap<String, ModelTokens>>;

/// Tokens by model, each as `[input, cache read, cache write of 5 minutes, of 1 hour, output]`.
pub type Spent = BTreeMap<String, [i64; 5]>;

/// What a session does now (docs/session-insights.md, "Live health"), as `activity.py` reads it
/// from the agent's own files or from T3. `None` is a signal the agent does not record, or, for a
/// time, something that has not happened yet. The texts and names are redacted before storage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Signals {
    /// The session's own record says a turn is under way.
    pub working: bool,
    /// The agent's question tool is open.
    pub asking: bool,
    pub running: Option<RunningTool>,
    pub last_record_at: Option<Timestamp>,
    /// When the model last got something to answer: a prompt or a tool's result.
    pub model_since: Option<Timestamp>,
    pub failures: Option<FailureRun>,
    pub edit_at: Option<Timestamp>,
    pub test_at: Option<Timestamp>,
    pub commit_at: Option<Timestamp>,
    pub push_at: Option<Timestamp>,
    pub context_tokens: Option<i64>,
    pub context_window: Option<i64>,
    /// Tokens a turn, on average over the last ten.
    pub context_growth: Option<i64>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub plan_mode: Option<bool>,
    pub subagents: usize,
    /// Since the last commit, or since the session began without one.
    pub spent: Option<Spent>,
    pub last_hour: Option<Spent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningTool {
    pub at: Option<Timestamp>,
    pub tool: String,
    pub text: Option<String>,
    /// The median of the call's last runs in this Box; `None` before it ran three times.
    #[serde(default, deserialize_with = "whole_seconds")]
    pub usual_seconds: Option<i64>,
}

/// The current run of failures of one call with one error. `hash` names the tool, the input and
/// the error, whose text never leaves the Box.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureRun {
    pub count: u32,
    pub hash: String,
    pub tool: String,
    pub text: Option<String>,
    pub since: Option<Timestamp>,
    pub at: Option<Timestamp>,
}

fn whole_seconds<'de, D: Deserializer<'de>>(value: D) -> Result<Option<i64>, D::Error> {
    Ok(Option::<f64>::deserialize(value)?.map(|seconds| seconds.round() as i64))
}

/// One T3 thread as stored, or a session run without T3: the title is redacted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub title: String,
    pub agent: Option<String>,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub prompts: i64,
    pub last_at: Option<Timestamp>,
    /// The thread's newest tool call: its name and its text, redacted as [`LastTool::text`] is.
    pub last_tool: Option<ThreadTool>,
    /// A session no T3 thread runs; its key is the agent's own session ID.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub direct: bool,
    /// `None` for a thread quiet for a day, and in a sample stored before the signals were.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signals: Option<Signals>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadTool {
    pub at: Timestamp,
    pub name: String,
    /// Absent in a sample stored before the text was.
    #[serde(default)]
    pub text: Option<String>,
    pub failed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolCount {
    pub calls: i64,
    pub errors: i64,
}

/// A failed tool call. Never its input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedTool {
    pub at: Timestamp,
    pub tool: String,
    #[serde(default)]
    pub thread: Option<String>,
}

/// What `activity.py` prints. The tokens and the counts are the sample; every other part is what a
/// Box made of its agents' files, so an odd value in one costs that one.
#[derive(Debug, Deserialize)]
struct Reading {
    agents: BTreeMap<String, AgentTokens>,
    tool_calls: i64,
    tool_errors: i64,
    prompts: i64,
    #[serde(default, deserialize_with = "readable")]
    last_prompt: Option<LastPrompt>,
    #[serde(default, deserialize_with = "readable")]
    last_tool: Option<LastTool>,
    #[serde(default)]
    models: Models,
    #[serde(default, deserialize_with = "readable_threads")]
    threads: BTreeMap<String, Thread>,
    #[serde(default)]
    tools: BTreeMap<String, ToolCount>,
    #[serde(default, deserialize_with = "readable_errors")]
    errors: Vec<FailedTool>,
}

fn readable<'de, D: Deserializer<'de>, T: DeserializeOwned>(value: D) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(value)?).ok())
}

/// A thread whose signals do not read is a thread without them.
fn readable_threads<'de, D: Deserializer<'de>>(value: D) -> Result<BTreeMap<String, Thread>, D::Error> {
    let threads = BTreeMap::<String, Value>::deserialize(value)?;

    Ok(threads
        .into_iter()
        .filter_map(|(id, mut thread)| {
            let signals = thread.as_object_mut()?.remove("signals");
            let mut thread: Thread = serde_json::from_value(thread).ok()?;
            thread.signals = signals.and_then(|signals| serde_json::from_value(signals).ok());
            Some((id, thread))
        })
        .collect())
}

fn readable_errors<'de, D: Deserializer<'de>>(value: D) -> Result<Vec<FailedTool>, D::Error> {
    let errors = Vec::<Value>::deserialize(value)?;

    Ok(errors
        .into_iter()
        .filter_map(|failed| serde_json::from_value(failed).ok())
        .collect())
}

/// Reads each of `machines` that has a record, at most [`CONCURRENT`] at once, and writes one
/// sample per Box that answered, all at `now`. A Box that fails, times out or prints something
/// else gets no sample this time and holds up no other.
pub async fn sample(machines: Vec<String>, now: Timestamp) -> laravel::Result<()> {
    if machines.is_empty() {
        return Ok(());
    }
    let records = BoxRecord::query()
        .filter(BoxRecord::machine.is_in(machines))
        .get()
        .await?;
    let rows: Vec<_> = stream::iter(records)
        .map(|record| async move {
            let reading = read(&record).await?;
            let redactor = match Redactor::of_box(&record).await {
                Ok(redactor) => redactor,
                Err(error) => {
                    tracing::warn!(machine = %record.machine, %error, "no activity sample: its redaction failed");
                    return None;
                }
            };
            let previous = newest_details(record.id).await.unwrap_or_else(|error| {
                tracing::warn!(machine = %record.machine, %error, "storing the whole activity detail: the newest one was not read");
                None
            });
            Some(stored(&record, now, reading, &redactor, previous.as_ref()))
        })
        .buffer_unordered(CONCURRENT)
        .filter_map(|row| async move { row })
        .collect()
        .await;
    if !rows.is_empty() {
        BoxActivitySample::insert(rows).await?;
    }

    Ok(())
}

/// The retention of [`box_usage::compact`] for the activity samples: a bucket's rows become its
/// last one, whose counters and snapshots are the bucket's, standing for 15 minutes. The kept row
/// takes the newest threads, tools and errors that a row of its bucket stored, so deleting the
/// row that stored a change does not lose it. The usage sampler calls it only after a sample that
/// worked.
pub async fn compact(now: Timestamp) -> laravel::Result<()> {
    BoxActivitySample::query()
        .filter(BoxActivitySample::box_id.is_null() & BoxActivitySample::sampled_at.lt(now - HISTORY))
        .delete()
        .await?;
    let rows = BoxActivitySample::query()
        .filter(
            BoxActivitySample::sampled_at.lt(box_usage::compaction_cutoff(now))
                & BoxActivitySample::minutes.lt(box_usage::BUCKET_MINUTES),
        )
        .order_by(BoxActivitySample::box_id)
        .order_by(BoxActivitySample::sampled_at)
        .order_by(BoxActivitySample::id)
        .get()
        .await?;
    for mut bucket in box_usage::by_bucket(rows, |row| (row.box_id, row.sampled_at)) {
        let Some(last) = bucket.pop() else { continue };
        update!(BoxActivitySample::query().filter(BoxActivitySample::id.eq(last.id)) {
            minutes: box_usage::BUCKET_MINUTES,
        })
        .await?;
        if last.threads.is_none()
            && let Some(changed) = bucket.iter().rev().find_map(StoredDetails::of)
        {
            update!(BoxActivitySample::query().filter(BoxActivitySample::id.eq(last.id)) {
                threads: Some(changed.threads),
                tools: Some(changed.tools),
                errors: Some(changed.errors),
            })
            .await?;
        }
        let others: Vec<u64> = bucket.iter().map(|row| row.id).collect();
        BoxActivitySample::query()
            .filter(BoxActivitySample::id.is_in(others))
            .delete()
            .await?;
    }
    BoxActivitySample::query()
        .filter(BoxActivitySample::sampled_at.lt(now - box_usage::KEEP))
        .delete()
        .await?;

    Ok(())
}

/// One run of the script on the Box. Its output is never logged.
async fn read(record: &BoxRecord) -> Option<Reading> {
    let name = record.machine.parse().ok()?;
    let result = sc::connect(&name, "python3 -")
        .ok()?
        .input(SCRIPT)
        .timeout(20.seconds())
        .run()
        .await
        .ok()?;
    if !result.successful() {
        return None;
    }

    serde_json::from_str(result.output().trim()).ok()
}

/// The threads, tools and failed tool calls of a sample as stored, which are stored together and
/// only when they differ from the Box's newest stored ones.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredDetails {
    threads: String,
    tools: String,
    errors: String,
}

impl StoredDetails {
    /// What the row stored, `None` for a row that left it unchanged.
    fn of(row: &BoxActivitySample) -> Option<Self> {
        Some(Self {
            threads: row.threads.clone()?,
            tools: row.tools.clone().unwrap_or_else(|| "{}".to_owned()),
            errors: row.errors.clone().unwrap_or_else(|| "[]".to_owned()),
        })
    }
}

/// The details the Box's newest row that stored them holds, which every row after it without
/// its own repeats.
async fn newest_details(box_id: u64) -> laravel::Result<Option<StoredDetails>> {
    let row = BoxActivitySample::query()
        .filter(BoxActivitySample::box_id.eq(box_id) & BoxActivitySample::threads.is_not_null())
        .order_by(BoxActivitySample::sampled_at.desc())
        .order_by(BoxActivitySample::id.desc())
        .first()
        .await?;

    Ok(row.as_ref().and_then(StoredDetails::of))
}

/// The threads of the Box's newest sample and when it was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latest {
    pub sampled_at: Timestamp,
    pub threads: BTreeMap<String, Thread>,
}

impl Latest {
    /// Reading the Box has failed since: the signals are as of `sampled_at`, not live.
    pub fn stale(&self, now: Timestamp) -> bool {
        now.duration_since(self.sampled_at) > STALE_AFTER
    }
}

pub async fn latest(box_id: u64) -> laravel::Result<Option<Latest>> {
    let newest = BoxActivitySample::query()
        .filter(BoxActivitySample::box_id.eq(box_id))
        .order_by(BoxActivitySample::sampled_at.desc())
        .order_by(BoxActivitySample::id.desc())
        .first()
        .await?;
    let Some(newest) = newest else {
        return Ok(None);
    };

    Ok(Some(Latest {
        sampled_at: newest.sampled_at,
        threads: threads(box_id).await?,
    }))
}

/// The threads of the Box's newest stored activity, by thread ID. Empty when none was stored.
pub async fn threads(box_id: u64) -> laravel::Result<BTreeMap<String, Thread>> {
    Ok(newest_details(box_id)
        .await?
        .and_then(|details| serde_json::from_str(&details.threads).ok())
        .unwrap_or_default())
}

/// A text the Box sent, as it is stored: redacted as it was written, then on one line, and only then
/// cut to `chars`.
fn kept(redactor: &Redactor, text: &str, chars: usize) -> String {
    let redacted = if text.chars().count() >= SENT_CHARS {
        redactor.text_cut_short(text)
    } else {
        redactor.text(text)
    };
    let line = redacted.split_whitespace().collect::<Vec<_>>().join(" ");

    line.chars().take(chars).collect()
}

fn redacted(mut signals: Signals, redactor: &Redactor) -> Signals {
    let word = |text: &str| kept(redactor, text, TOOL_NAME_CHARS);
    let text = |text: &str| kept(redactor, text, TEXT_CHARS);
    if let Some(running) = &mut signals.running {
        running.tool = word(&running.tool);
        running.text = running.text.as_deref().map(text);
    }
    if let Some(failures) = &mut signals.failures {
        failures.tool = word(&failures.tool);
        failures.text = failures.text.as_deref().map(text);
    }
    for mode in [&mut signals.model, &mut signals.effort, &mut signals.permission_mode] {
        *mode = mode.as_deref().map(word);
    }

    signals
}

fn stored(
    record: &BoxRecord,
    now: Timestamp,
    reading: Reading,
    redactor: &Redactor,
    previous: Option<&StoredDetails>,
) -> crate::models::BoxActivitySampleRow {
    let (input_tokens, output_tokens) = reading.agents.values().fold((0, 0), |(input, output), agent| {
        (input + agent.input, output + agent.output)
    });
    let text = |text: &str| kept(redactor, text, TEXT_CHARS);
    let name = |name: &str| kept(redactor, name, TOOL_NAME_CHARS);
    let agents = serde_json::to_string(&reading.agents).unwrap_or_else(|_| "{}".to_owned());
    let models = serde_json::to_string(&reading.models).unwrap_or_else(|_| "{}".to_owned());
    let threads: BTreeMap<String, Thread> = reading
        .threads
        .into_iter()
        .map(|(id, mut thread)| {
            thread.title = kept(redactor, &thread.title, THREAD_TITLE_CHARS);
            if let Some(tool) = &mut thread.last_tool {
                tool.name = name(&tool.name);
                tool.text = tool.text.as_deref().map(text);
            }
            thread.signals = thread.signals.map(|signals| redacted(signals, redactor));
            (id, thread)
        })
        .collect();
    let threads = serde_json::to_string(&threads).unwrap_or_else(|_| "{}".to_owned());
    let tools: BTreeMap<String, ToolCount> = reading
        .tools
        .into_iter()
        .map(|(tool, count)| (name(&tool), count))
        .collect();
    let tools = serde_json::to_string(&tools).unwrap_or_else(|_| "{}".to_owned());
    let errors: Vec<FailedTool> = reading
        .errors
        .into_iter()
        .map(|failed| FailedTool {
            tool: name(&failed.tool),
            ..failed
        })
        .collect();
    let errors = serde_json::to_string(&errors).unwrap_or_else(|_| "[]".to_owned());
    let details = StoredDetails { threads, tools, errors };
    let changed = (previous != Some(&details)).then_some(details);
    let last_prompt = reading.last_prompt;
    let last_tool = reading.last_tool;

    row!(BoxActivitySample {
        machine: &record.machine,
        box_id: Some(record.id),
        sampled_at: now,
        input_tokens: input_tokens,
        output_tokens: output_tokens,
        tool_calls: reading.tool_calls,
        tool_errors: reading.tool_errors,
        prompts: reading.prompts,
        agents: agents,
        last_prompt_at: last_prompt.as_ref().map(|prompt| prompt.at),
        last_prompt: last_prompt.as_ref().map(|prompt| text(&prompt.text)),
        last_tool_at: last_tool.as_ref().map(|tool| tool.at),
        last_tool_kind: last_tool.as_ref().map(|tool| name(&tool.kind)),
        last_tool: last_tool.as_ref().map(|tool| text(&tool.text)),
        last_tool_failed: last_tool.as_ref().is_some_and(|tool| tool.failed),
        models: models,
        threads: changed.as_ref().map(|details| details.threads.clone()),
        tools: changed.as_ref().map(|details| details.tools.clone()),
        errors: changed.map(|details| details.errors),
    })
}

/// The Box's activity over the last hour and since it was made, from the stored samples alone.
/// `None` when the Box has none.
pub async fn of(box_id: u64) -> laravel::Result<Option<BoxActivity>> {
    let now = Timestamp::from(laravel::now());
    let samples = BoxActivitySample::query()
        .filter(BoxActivitySample::box_id.eq(box_id) & BoxActivitySample::sampled_at.ge(now - HISTORY))
        .order_by(BoxActivitySample::sampled_at)
        .order_by(BoxActivitySample::id)
        .get()
        .await?;
    let samples: Vec<Sample> = samples.iter().map(Sample::from).collect();

    Ok(summarize(&samples, now))
}

/// [`of`] for many Boxes, from what `history` read of them (#567).
pub async fn of_boxes(
    history: &mut History<Sample>,
    box_ids: &[u64],
) -> laravel::Result<std::collections::HashMap<u64, BoxActivity>> {
    let read = |since| async move {
        let rows = BoxActivitySample::query()
            .filter(BoxActivitySample::box_id.is_in(box_ids.to_vec()) & BoxActivitySample::sampled_at.ge(since))
            .order_by(BoxActivitySample::sampled_at)
            .order_by(BoxActivitySample::id)
            .get()
            .await?;
        let mut samples: std::collections::HashMap<u64, Vec<Sample>> = std::collections::HashMap::new();
        for row in &rows {
            if let Some(box_id) = row.box_id {
                samples.entry(box_id).or_default().push(Sample::from(row));
            }
        }
        Ok(samples)
    };
    let now = Timestamp::from(laravel::now());

    Ok(history
        .of("box_activity_samples", box_ids, read, |sample| sample.sampled_at)
        .await?
        .iter()
        .filter_map(|(box_id, samples)| Some((*box_id, summarize(samples, now)?)))
        .collect())
}

/// The activity that `samples`, oldest first, show at `now`.
pub fn summarize(samples: &[Sample], now: Timestamp) -> Option<BoxActivity> {
    let newest = samples.last()?;
    let first = samples.first().map(|sample| ActivityPoint {
        at: sample.sampled_at,
        tokens: None,
        tool_calls: None,
        tool_errors: None,
    });
    let mut hour = HourActivity::default();
    let mut points: Vec<_> = first.into_iter().collect();
    for pair in samples.windows(2) {
        let change = |counter: fn(&Counters) -> i64| change(&pair[0], &pair[1], counter);
        let input_tokens = change(|c| c.input_tokens);
        let output_tokens = change(|c| c.output_tokens);
        let tokens = change(|c| c.input_tokens + c.output_tokens);
        let tool_calls = change(|c| c.tool_calls);
        let tool_errors = change(|c| c.tool_errors);
        hour.tokens += tokens.unwrap_or(0);
        hour.input_tokens += input_tokens.unwrap_or(0);
        hour.output_tokens += output_tokens.unwrap_or(0);
        hour.tool_calls += tool_calls.unwrap_or(0);
        hour.tool_errors += tool_errors.unwrap_or(0);
        hour.prompts += change(|c| c.prompts).unwrap_or(0);
        points.push(ActivityPoint {
            at: pair[1].sampled_at,
            tokens,
            tool_calls,
            tool_errors,
        });
    }

    Some(BoxActivity {
        points,
        hour,
        total: TotalActivity {
            counters: newest.counters,
            agents: newest.agents.clone(),
        },
        last_prompt: newest.last_prompt.clone(),
        last_tool: newest.last_tool.clone(),
        sampled_at: newest.sampled_at,
        stale: now.duration_since(newest.sampled_at) > STALE_AFTER,
    })
}

/// How much a counter grew between two samples: `None` for no time between them or a counter
/// that went down.
fn change(before: &Sample, after: &Sample, counter: fn(&Counters) -> i64) -> Option<i64> {
    let grown = counter(&after.counters) - counter(&before.counters);
    (after.sampled_at > before.sampled_at && grown >= 0).then_some(grown)
}

impl From<&BoxActivitySample> for Sample {
    fn from(row: &BoxActivitySample) -> Self {
        Self {
            sampled_at: row.sampled_at,
            counters: Counters {
                input_tokens: row.input_tokens,
                output_tokens: row.output_tokens,
                tool_calls: row.tool_calls,
                tool_errors: row.tool_errors,
                prompts: row.prompts,
            },
            agents: serde_json::from_str(&row.agents).unwrap_or_default(),
            last_prompt: row.last_prompt_at.map(|at| LastPrompt {
                at,
                text: row.last_prompt.clone().unwrap_or_default(),
            }),
            last_tool: row.last_tool_at.map(|at| LastTool {
                at,
                kind: row.last_tool_kind.clone().unwrap_or_default(),
                text: row.last_tool.clone().unwrap_or_default(),
                failed: row.last_tool_failed,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn sample(second: i64, tokens: i64, tool_calls: i64, tool_errors: i64) -> Sample {
        Sample {
            sampled_at: at(second),
            counters: Counters {
                input_tokens: tokens,
                output_tokens: tokens / 10,
                tool_calls,
                tool_errors,
                prompts: tool_calls / 10,
            },
            agents: BTreeMap::new(),
            last_prompt: None,
            last_tool: None,
        }
    }

    #[test]
    fn each_point_is_what_grew_since_the_sample_before_and_the_hour_is_their_sum() {
        let activity = summarize(
            &[
                sample(0, 1_000, 10, 1),
                sample(60, 3_000, 30, 1),
                sample(120, 4_000, 50, 3),
            ],
            at(120),
        )
        .expect("activity");

        let tokens: Vec<_> = activity.points.iter().map(|p| p.tokens).collect();
        let tools: Vec<_> = activity.points.iter().map(|p| p.tool_calls).collect();
        let errors: Vec<_> = activity.points.iter().map(|p| p.tool_errors).collect();
        assert_eq!(tokens, [None, Some(2_200), Some(1_100)]);
        assert_eq!(tools, [None, Some(20), Some(20)]);
        assert_eq!(errors, [None, Some(0), Some(2)]);
        assert_eq!(
            activity.hour,
            HourActivity {
                tokens: 3_300,
                input_tokens: 3_000,
                output_tokens: 300,
                tool_calls: 40,
                tool_errors: 2,
                prompts: 4,
            }
        );
    }

    #[test]
    fn a_counter_that_went_down_gives_no_point_and_adds_nothing_to_the_hour() {
        let activity = summarize(
            &[
                sample(0, 5_000, 100, 9),
                sample(60, 1_000, 120, 2),
                sample(120, 1_500, 130, 2),
            ],
            at(120),
        )
        .expect("activity");

        assert_eq!(activity.points[1].tokens, None);
        assert_eq!(activity.points[1].tool_calls, Some(20));
        assert_eq!(activity.points[1].tool_errors, None);
        assert_eq!(activity.points[2].tokens, Some(550));
        assert_eq!(activity.hour.tokens, 550);
        assert_eq!(activity.hour.tool_calls, 30);
        assert_eq!(activity.hour.tool_errors, 0);
    }

    #[test]
    fn two_samples_at_one_time_give_no_point() {
        let activity = summarize(&[sample(60, 0, 0, 0), sample(60, 100, 1, 0)], at(60)).expect("activity");

        assert_eq!(activity.points[1].tokens, None);
        assert_eq!(activity.hour, HourActivity::default());
    }

    #[test]
    fn the_totals_and_the_last_action_are_the_newest_samples() {
        let mut newest = sample(60, 9_000, 70, 4);
        newest.agents.insert(
            "codex".to_owned(),
            AgentTokens {
                input: 9_000,
                output: 900,
            },
        );
        newest.last_tool = Some(LastTool {
            at: at(50),
            kind: "command_execution".to_owned(),
            text: "cargo test".to_owned(),
            failed: true,
        });
        let activity = summarize(&[sample(0, 1, 1, 1), newest.clone()], at(60)).expect("activity");

        assert_eq!(activity.total.counters, newest.counters);
        assert_eq!(activity.total.agents, newest.agents);
        assert_eq!(activity.last_tool, newest.last_tool);
        assert_eq!(activity.last_prompt, None);
        assert_eq!(activity.sampled_at, at(60));
    }

    #[test]
    fn activity_is_stale_once_the_newest_sample_is_older_than_three_minutes() {
        let samples = [sample(0, 0, 0, 0)];

        assert!(!summarize(&samples, at(180)).expect("activity").stale);
        assert!(summarize(&samples, at(181)).expect("activity").stale);
    }

    #[test]
    fn the_script_sends_as_much_of_a_text_as_the_kitchen_takes_for_cut() {
        assert!(SCRIPT.contains(&format!("\nTEXT_LIMIT = {SENT_CHARS}\n")));
    }

    #[test]
    fn a_box_without_samples_has_no_activity() {
        assert_eq!(summarize(&[], at(0)), None);
    }
}
