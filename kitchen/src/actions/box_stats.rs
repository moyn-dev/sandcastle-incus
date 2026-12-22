//! A Box's statistics over a range (#427): CPU, memory, disk and network I/O, tokens per model,
//! tool calls, threads and failed tool calls, from the stored samples alone. Nothing here runs
//! `sc` or reaches a Box. The math is pure (`compute`); `of` is the read around it.
//!
//! A bucket value of `None` is a gap: no sample, a counter that went back (a restart, or the
//! agents' files removed), or two samples further apart than three times the later one's span.
//! It is never zero.

use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::actions::box_activity::{FailedTool, Models, Thread, ToolCount};
use crate::actions::box_usage::STALE_AFTER;
use crate::models::{BoxActivitySample, BoxUsageSample};

/// The CPU time of one core per second, the allowance when Incus names none.
const ONE_CORE_NS: f64 = 1e9;
/// How many intervals of a sample's own span may lie between it and the one before it.
const GAP_FACTOR: i64 = 3;
/// How far before the range a sample is read, so that the first bucket has a sample to compare
/// with: three of the longest spans.
const LOOKBACK: SignedDuration = SignedDuration::from_mins(45);
const TOP_TOOLS: usize = 20;
const TOP_ERRORS: usize = 20;
const TOP_THREADS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    Hour,
    SixHours,
    Day,
    Week,
    Month,
}

impl Range {
    pub const ALL: [Range; 5] = [Self::Hour, Self::SixHours, Self::Day, Self::Week, Self::Month];

    /// The range a query names; the day for none or an unknown one.
    pub fn named(typed: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|range| Some(range.as_str()) == typed)
            .unwrap_or(Self::Day)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::SixHours => "6h",
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
        }
    }

    pub fn span_seconds(self) -> i64 {
        match self {
            Self::Hour => 3_600,
            Self::SixHours => 6 * 3_600,
            Self::Day => 24 * 3_600,
            Self::Week => 7 * 24 * 3_600,
            Self::Month => 30 * 24 * 3_600,
        }
    }

    pub fn step_seconds(self) -> i64 {
        match self {
            Self::Hour => 60,
            Self::SixHours => 5 * 60,
            Self::Day => 15 * 60,
            Self::Week => 2 * 3_600,
            Self::Month => 6 * 3_600,
        }
    }

    pub fn names() -> Vec<&'static str> {
        Self::ALL.iter().map(|range| range.as_str()).collect()
    }
}

/// The buckets of a range at a time: `buckets` of `step` seconds, aligned to the epoch, the last
/// one holding `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub from: Timestamp,
    pub to: Timestamp,
    step: i64,
    buckets: usize,
}

impl Window {
    pub fn new(range: Range, now: Timestamp) -> Self {
        let step = range.step_seconds();
        let buckets = (range.span_seconds() / step) as usize;
        let last = now.as_second().div_euclid(step) * step;
        let first = last - (buckets as i64 - 1) * step;

        Self {
            from: Timestamp::from_second(first).unwrap_or(now),
            to: now,
            step,
            buckets,
        }
    }

    fn index(&self, at: Timestamp) -> Option<usize> {
        let since = at.as_second() - self.from.as_second();
        let index = usize::try_from(since.div_euclid(self.step)).ok()?;
        (since >= 0 && index < self.buckets).then_some(index)
    }

    fn start(&self, index: usize) -> Timestamp {
        Timestamp::from_second(self.from.as_second() + index as i64 * self.step).unwrap_or(self.from)
    }

    pub fn step_seconds(&self) -> i64 {
        self.step
    }
}

/// One stored usage sample, as the math works with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub at: Timestamp,
    pub minutes: i64,
    pub cpu_ns: i64,
    pub cpu_allowance_ns: i64,
    pub memory_bytes: i64,
    pub memory_min_bytes: i64,
    pub memory_max_bytes: i64,
    pub memory_peak_bytes: Option<i64>,
    pub memory_limit_bytes: i64,
    pub processes: Option<i64>,
    pub disk_read_bytes: Option<i64>,
    pub disk_write_bytes: Option<i64>,
    pub net_rx_bytes: Option<i64>,
    pub net_tx_bytes: Option<i64>,
}

impl From<&BoxUsageSample> for UsageRow {
    fn from(row: &BoxUsageSample) -> Self {
        Self {
            at: row.sampled_at,
            minutes: row.minutes.max(1),
            cpu_ns: row.cpu_ns,
            cpu_allowance_ns: row.cpu_allowance_ns,
            memory_bytes: row.memory_bytes,
            memory_min_bytes: row.memory_min_bytes.unwrap_or(row.memory_bytes),
            memory_max_bytes: row.memory_max_bytes.unwrap_or(row.memory_bytes),
            memory_peak_bytes: row.memory_peak_bytes,
            memory_limit_bytes: row.memory_limit_bytes,
            processes: row.processes,
            disk_read_bytes: row.disk_read_bytes,
            disk_write_bytes: row.disk_write_bytes,
            net_rx_bytes: row.net_rx_bytes,
            net_tx_bytes: row.net_tx_bytes,
        }
    }
}

/// One stored activity sample, as the math works with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityRow {
    pub at: Option<Timestamp>,
    pub minutes: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub prompts: i64,
    /// Whether `models` says what the tokens were: a row from before models were stored holds
    /// tokens that no model accounts for, and no delta may start from it.
    pub models_known: bool,
    pub models: BTreeMap<(String, String), crate::actions::box_activity::ModelTokens>,
    /// What the row stored of the threads, tools and failed tool calls, `None` for a row that
    /// left them unchanged: they are those of the row before that has them ([`compute`]).
    pub detail: Option<Arc<Detail>>,
}

/// The threads, tools and failed tool calls of a Box, which a sample stores only when they
/// change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detail {
    pub threads: BTreeMap<String, Thread>,
    pub tools: BTreeMap<String, ToolCount>,
    pub errors: Vec<FailedTool>,
}

impl Detail {
    fn of(row: &BoxActivitySample) -> Option<Arc<Self>> {
        let threads = row.threads.as_deref()?;
        Some(Arc::new(Self {
            threads: t3_threads(threads),
            tools: row
                .tools
                .as_deref()
                .and_then(|tools| serde_json::from_str(tools).ok())
                .unwrap_or_default(),
            errors: row
                .errors
                .as_deref()
                .and_then(|errors| serde_json::from_str(errors).ok())
                .unwrap_or_default(),
        }))
    }
}

/// `activity` with every row's detail, a row that stored none taking the one before it (none
/// before any row that has one is empty).
fn carry_forward(activity: &[ActivityRow]) -> Vec<ActivityRow> {
    let mut carried: Arc<Detail> = Arc::default();
    activity
        .iter()
        .map(|row| {
            carried = row.detail.clone().unwrap_or(carried.clone());
            ActivityRow {
                detail: Some(carried.clone()),
                ..row.clone()
            }
        })
        .collect()
}

impl ActivityRow {
    /// The row's detail; empty for a row that has none and none before it.
    fn detail(&self) -> &Detail {
        static NONE: Detail = Detail {
            threads: BTreeMap::new(),
            tools: BTreeMap::new(),
            errors: Vec::new(),
        };

        self.detail.as_deref().unwrap_or(&NONE)
    }
}

impl From<&BoxActivitySample> for ActivityRow {
    fn from(row: &BoxActivitySample) -> Self {
        let models: Models = serde_json::from_str(&row.models).unwrap_or_default();
        Self {
            at: Some(row.sampled_at),
            minutes: row.minutes.max(1),
            tool_calls: row.tool_calls,
            tool_errors: row.tool_errors,
            prompts: row.prompts,
            models_known: !models.is_empty() || row.input_tokens + row.output_tokens == 0,
            models: models
                .into_iter()
                .flat_map(|(agent, by_model)| {
                    by_model
                        .into_iter()
                        .map(move |(model, tokens)| ((agent.clone(), model), tokens))
                })
                .collect(),
            detail: Detail::of(row),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoxStats {
    pub from: Timestamp,
    pub to: Timestamp,
    pub buckets: Vec<StatsBucket>,
    pub memory_limit_bytes: Option<i64>,
    pub memory_peak_bytes: Option<i64>,
    pub sampled_at: Option<Timestamp>,
    pub stale: bool,
    pub totals: StatsTotals,
    pub agents: Vec<AgentStats>,
    pub models: Vec<ModelStats>,
    pub threads: Vec<ThreadStats>,
    pub tools: Vec<ToolStats>,
    pub errors: Vec<ErrorStats>,
}

impl BoxStats {
    /// Whether any sample or counted interval falls in the range.
    pub fn has_samples(&self) -> bool {
        self.buckets
            .iter()
            .any(|bucket| bucket.memory_bytes.is_some() || bucket.tokens.is_some() || bucket.tool_calls.is_some())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StatsTotals {
    pub cpu_percent: Option<f64>,
    pub memory_bytes: Option<i64>,
    pub disk_read_bytes: i64,
    pub disk_write_bytes: i64,
    pub net_rx_bytes: i64,
    pub net_tx_bytes: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub tokens: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub prompts: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatsBucket {
    pub at: Timestamp,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: Option<i64>,
    pub memory_min_bytes: Option<i64>,
    pub memory_max_bytes: Option<i64>,
    pub processes: Option<i64>,
    pub disk_read_bps: Option<f64>,
    pub disk_write_bps: Option<f64>,
    pub net_rx_bps: Option<f64>,
    pub net_tx_bps: Option<f64>,
    /// "agent/model" to tokens in the bucket.
    pub tokens: Option<BTreeMap<String, i64>>,
    pub tool_calls: Option<i64>,
    pub tool_errors: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AgentStats {
    pub agent: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub prompts: i64,
    pub threads: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelStats {
    pub agent: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThreadStats {
    pub id: String,
    pub title: String,
    pub agent: Option<String>,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub prompts: i64,
    pub last_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolStats {
    pub name: String,
    pub calls: i64,
    pub errors: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ErrorStats {
    pub at: Timestamp,
    pub tool: String,
    pub thread_id: Option<String>,
    pub thread_title: Option<String>,
}

/// The Box's statistics over `range`, from its stored samples. A Box without samples has empty
/// buckets, which are all gaps.
pub async fn of(box_id: u64, range: Range) -> laravel::Result<BoxStats> {
    let now = Timestamp::from(laravel::now());
    let window = Window::new(range, now);
    let since = window.from - LOOKBACK;
    let usage = BoxUsageSample::query()
        .filter(
            BoxUsageSample::box_id.eq(box_id)
                & BoxUsageSample::sampled_at.ge(since)
                & BoxUsageSample::sampled_at.le(now),
        )
        .order_by(BoxUsageSample::sampled_at)
        .order_by(BoxUsageSample::id)
        .get()
        .await?;
    let activity = BoxActivitySample::query()
        .filter(
            BoxActivitySample::box_id.eq(box_id)
                & BoxActivitySample::sampled_at.ge(since)
                & BoxActivitySample::sampled_at.le(now),
        )
        .order_by(BoxActivitySample::sampled_at)
        .order_by(BoxActivitySample::id)
        .get()
        .await?;
    let usage: Vec<UsageRow> = usage.iter().map(UsageRow::from).collect();
    let mut activity: Vec<ActivityRow> = activity.iter().map(ActivityRow::from).collect();
    if let Some(first) = activity.first_mut()
        && first.detail.is_none()
        && let Some(at) = first.at
    {
        first.detail = BoxActivitySample::query()
            .filter(
                BoxActivitySample::box_id.eq(box_id)
                    & BoxActivitySample::threads.is_not_null()
                    & BoxActivitySample::sampled_at.le(at),
            )
            .order_by(BoxActivitySample::sampled_at.desc())
            .order_by(BoxActivitySample::id.desc())
            .first()
            .await?
            .as_ref()
            .and_then(Detail::of);
    }

    Ok(compute(&window, &usage, &activity, now))
}

/// A counter's growth between two samples as bytes over seconds.
#[derive(Debug, Clone, Copy, Default)]
struct Rate {
    bytes: i64,
    seconds: f64,
}

impl Rate {
    fn add(&mut self, before: Option<i64>, after: Option<i64>, seconds: f64) {
        if let (Some(before), Some(after)) = (before, after)
            && after >= before
        {
            self.bytes += after - before;
            self.seconds += seconds;
        }
    }

    fn per_second(self) -> Option<f64> {
        (self.seconds > 0.0).then(|| self.bytes as f64 / self.seconds)
    }
}

/// What the intervals of one bucket (or of the whole range) add up to.
#[derive(Debug, Clone, Copy, Default)]
struct Usage {
    used_ns: f64,
    allowed_ns: f64,
    disk_read: Rate,
    disk_write: Rate,
    net_rx: Rate,
    net_tx: Rate,
}

impl Usage {
    fn add(&mut self, before: &UsageRow, after: &UsageRow) {
        let seconds = after.at.duration_since(before.at).as_secs_f64();
        let used = after.cpu_ns - before.cpu_ns;
        if used >= 0 {
            let allowance = match after.cpu_allowance_ns {
                0 => ONE_CORE_NS,
                allowance => allowance as f64,
            };
            self.used_ns += used as f64;
            self.allowed_ns += seconds * allowance;
        }
        self.disk_read
            .add(before.disk_read_bytes, after.disk_read_bytes, seconds);
        self.disk_write
            .add(before.disk_write_bytes, after.disk_write_bytes, seconds);
        self.net_rx.add(before.net_rx_bytes, after.net_rx_bytes, seconds);
        self.net_tx.add(before.net_tx_bytes, after.net_tx_bytes, seconds);
    }

    fn cpu_percent(&self) -> Option<f64> {
        (self.allowed_ns > 0.0).then(|| self.used_ns / self.allowed_ns * 100.0)
    }
}

/// The memory and process rows of a bucket, weighted by the minutes each stands for.
#[derive(Debug, Clone, Copy, Default)]
struct Gauges {
    memory_sum: i128,
    memory_weight: i128,
    memory_min: Option<i64>,
    memory_max: Option<i64>,
    processes_sum: i128,
    processes_weight: i128,
}

impl Gauges {
    fn add(&mut self, row: &UsageRow) {
        let minutes = i128::from(row.minutes);
        self.memory_sum += i128::from(row.memory_bytes) * minutes;
        self.memory_weight += minutes;
        self.memory_min = Some(
            self.memory_min
                .map_or(row.memory_min_bytes, |min| min.min(row.memory_min_bytes)),
        );
        self.memory_max = Some(
            self.memory_max
                .map_or(row.memory_max_bytes, |max| max.max(row.memory_max_bytes)),
        );
        if let Some(processes) = row.processes {
            self.processes_sum += i128::from(processes) * minutes;
            self.processes_weight += minutes;
        }
    }

    fn memory(&self) -> Option<i64> {
        average(self.memory_sum, self.memory_weight)
    }

    fn processes(&self) -> Option<i64> {
        average(self.processes_sum, self.processes_weight)
    }
}

fn average(sum: i128, weight: i128) -> Option<i64> {
    (weight > 0).then(|| ((sum + weight / 2) / weight) as i64)
}

#[derive(Debug, Clone, Default)]
struct Activity {
    /// `None` until an interval counted.
    tokens: Option<BTreeMap<String, i64>>,
    tool_calls: Option<i64>,
    tool_errors: Option<i64>,
}

fn grown(activity: &mut Option<i64>, before: i64, after: i64) -> i64 {
    match after - before {
        grown if grown >= 0 => {
            *activity = Some(activity.unwrap_or(0) + grown);
            grown
        }
        _ => 0,
    }
}

/// The pairs of consecutive samples whose gap is at most [`GAP_FACTOR`] times the later one's
/// span. A restart or a long silence is no interval.
fn intervals<'a, T>(
    rows: &'a [T],
    at: impl Fn(&T) -> Option<Timestamp> + 'a,
    minutes: impl Fn(&T) -> i64 + 'a,
) -> impl Iterator<Item = (&'a T, &'a T)> {
    rows.windows(2).filter_map(move |pair| {
        let (before, after) = (at(&pair[0])?, at(&pair[1])?);
        let gap = after.as_second() - before.as_second();
        (gap > 0 && gap <= GAP_FACTOR * minutes(&pair[1]) * 60).then_some((&pair[0], &pair[1]))
    })
}

/// The T3 threads of a stored sample. A session run without T3 is a thread of the Dashboard alone.
fn t3_threads(stored: &str) -> BTreeMap<String, Thread> {
    let mut threads: BTreeMap<String, Thread> = serde_json::from_str(stored).unwrap_or_default();
    threads.retain(|_, thread| !thread.direct);

    threads
}

/// Takes `Thread::agent` ("claudeAgent", "antigravity") to the name tokens are counted under
/// ("claude", "agy").
pub fn agent_key(agent: &str) -> String {
    let lower = agent.to_ascii_lowercase();
    if lower == "antigravity" {
        return "agy".to_owned();
    }

    lower
        .strip_suffix("agent")
        .filter(|rest| !rest.is_empty())
        .unwrap_or(&lower)
        .to_owned()
}

#[derive(Debug, Default)]
struct Totals {
    models: BTreeMap<(String, String), (i64, i64, i64)>,
    tool_calls: i64,
    tool_errors: i64,
    prompts: i64,
    threads: BTreeMap<String, (i64, i64, i64)>,
    tools: BTreeMap<String, (i64, i64)>,
}

/// The statistics that `usage` and `activity`, both oldest first, show for `window` at `now`. A
/// row of `activity` without a detail repeats the one before it; the first row of a range has
/// the one the Box last stored before it (`of` reads it).
pub fn compute(window: &Window, usage: &[UsageRow], activity: &[ActivityRow], now: Timestamp) -> BoxStats {
    let activity = &carry_forward(activity)[..];
    let mut gauges = vec![Gauges::default(); window.buckets];
    let mut sums = vec![Usage::default(); window.buckets];
    let mut counted = vec![Activity::default(); window.buckets];
    let mut all_gauges = Gauges::default();
    let mut all_usage = Usage::default();
    let mut peak: Option<i64> = None;

    for row in usage {
        if let Some(index) = window.index(row.at) {
            gauges[index].add(row);
            all_gauges.add(row);
            let row_peak = row.memory_peak_bytes.unwrap_or(row.memory_max_bytes);
            peak = Some(peak.map_or(row_peak, |peak| peak.max(row_peak)));
        }
    }
    for (before, after) in intervals(usage, |row| Some(row.at), |row| row.minutes) {
        if let Some(index) = window.index(after.at) {
            sums[index].add(before, after);
            all_usage.add(before, after);
        }
    }

    let mut totals = Totals::default();
    for (before, after) in intervals(activity, |row| row.at, |row| row.minutes) {
        let Some(index) = after.at.and_then(|at| window.index(at)) else {
            continue;
        };
        let bucket = &mut counted[index];
        totals.tool_calls += grown(&mut bucket.tool_calls, before.tool_calls, after.tool_calls);
        totals.tool_errors += grown(&mut bucket.tool_errors, before.tool_errors, after.tool_errors);
        let mut ignored = None;
        totals.prompts += grown(&mut ignored, before.prompts, after.prompts);
        if before.models_known {
            let tokens = bucket.tokens.get_or_insert_with(BTreeMap::new);
            for (key, now) in &after.models {
                let was = before.models.get(key).copied().unwrap_or_default();
                let (input, output, cached) = (
                    (now.input - was.input).max(0),
                    (now.output - was.output).max(0),
                    (now.cached - was.cached).max(0),
                );
                if input + output + cached > 0 {
                    let sum = totals.models.entry(key.clone()).or_default();
                    *sum = (sum.0 + input, sum.1 + output, sum.2 + cached);
                }
                if input + output > 0 {
                    *tokens.entry(format!("{}/{}", key.0, key.1)).or_default() += input + output;
                }
            }
        }
        let (before_detail, after_detail) = (before.detail(), after.detail());
        for (id, thread) in &after_detail.threads {
            let was = before_detail.threads.get(id).cloned().unwrap_or_default();
            let sum = totals.threads.entry(id.clone()).or_default();
            *sum = (
                sum.0 + (thread.tool_calls - was.tool_calls).max(0),
                sum.1 + (thread.tool_errors - was.tool_errors).max(0),
                sum.2 + (thread.prompts - was.prompts).max(0),
            );
        }
        for (name, tool) in &after_detail.tools {
            let was = before_detail.tools.get(name).copied().unwrap_or_default();
            let sum = totals.tools.entry(name.clone()).or_default();
            *sum = (
                sum.0 + (tool.calls - was.calls).max(0),
                sum.1 + (tool.errors - was.errors).max(0),
            );
        }
    }

    let buckets = (0..window.buckets)
        .map(|index| StatsBucket {
            at: window.start(index),
            cpu_percent: sums[index].cpu_percent(),
            memory_bytes: gauges[index].memory(),
            memory_min_bytes: gauges[index].memory_min,
            memory_max_bytes: gauges[index].memory_max,
            processes: gauges[index].processes(),
            disk_read_bps: sums[index].disk_read.per_second(),
            disk_write_bps: sums[index].disk_write.per_second(),
            net_rx_bps: sums[index].net_rx.per_second(),
            net_tx_bps: sums[index].net_tx.per_second(),
            tokens: counted[index].tokens.clone(),
            tool_calls: counted[index].tool_calls,
            tool_errors: counted[index].tool_errors,
        })
        .collect();

    let newest = usage.last();
    let newest_activity = activity.last();
    let titles: BTreeMap<&str, &str> = newest_activity
        .into_iter()
        .flat_map(|row| {
            row.detail()
                .threads
                .iter()
                .map(|(id, thread)| (id.as_str(), thread.title.as_str()))
        })
        .collect();
    let models: Vec<ModelStats> = {
        let mut models: Vec<_> = totals
            .models
            .iter()
            .map(|((agent, model), (input, output, cached))| ModelStats {
                agent: agent.clone(),
                model: model.clone(),
                input_tokens: *input,
                output_tokens: *output,
                cached_tokens: *cached,
            })
            .collect();
        models.sort_by(|a, b| {
            (b.input_tokens + b.output_tokens)
                .cmp(&(a.input_tokens + a.output_tokens))
                .then_with(|| (&a.agent, &a.model).cmp(&(&b.agent, &b.model)))
        });
        models
    };
    let threads = thread_stats(window, newest_activity, &totals);
    let agents = agent_stats(&models, &threads);

    BoxStats {
        from: window.from,
        to: window.to,
        buckets,
        memory_limit_bytes: newest.map(|row| row.memory_limit_bytes),
        memory_peak_bytes: peak,
        sampled_at: newest.map(|row| row.at),
        stale: newest.is_none_or(|row| now.duration_since(row.at) > STALE_AFTER),
        totals: StatsTotals {
            cpu_percent: all_usage.cpu_percent(),
            memory_bytes: all_gauges.memory(),
            disk_read_bytes: all_usage.disk_read.bytes,
            disk_write_bytes: all_usage.disk_write.bytes,
            net_rx_bytes: all_usage.net_rx.bytes,
            net_tx_bytes: all_usage.net_tx.bytes,
            input_tokens: models.iter().map(|m| m.input_tokens).sum(),
            output_tokens: models.iter().map(|m| m.output_tokens).sum(),
            cached_tokens: models.iter().map(|m| m.cached_tokens).sum(),
            tokens: models.iter().map(|m| m.input_tokens + m.output_tokens).sum(),
            tool_calls: totals.tool_calls,
            tool_errors: totals.tool_errors,
            prompts: totals.prompts,
        },
        agents,
        models,
        threads,
        tools: tool_stats(&totals),
        errors: error_stats(window, newest_activity, &titles),
    }
}

fn thread_stats(window: &Window, newest: Option<&ActivityRow>, totals: &Totals) -> Vec<ThreadStats> {
    let mut threads: Vec<ThreadStats> = newest
        .into_iter()
        .flat_map(|row| row.detail().threads.iter())
        .filter_map(|(id, thread)| {
            let (tool_calls, tool_errors, prompts) = totals.threads.get(id).copied().unwrap_or_default();
            let active = tool_calls + tool_errors + prompts > 0 || thread.last_at.is_some_and(|at| at >= window.from);
            active.then(|| ThreadStats {
                id: id.clone(),
                title: thread.title.clone(),
                agent: thread.agent.clone(),
                tool_calls,
                tool_errors,
                prompts,
                last_at: thread.last_at,
            })
        })
        .collect();
    threads.sort_by(|a, b| b.last_at.cmp(&a.last_at).then_with(|| a.id.cmp(&b.id)));
    threads.truncate(TOP_THREADS);

    threads
}

fn agent_stats(models: &[ModelStats], threads: &[ThreadStats]) -> Vec<AgentStats> {
    let mut agents: BTreeMap<String, AgentStats> = BTreeMap::new();
    for model in models {
        let agent = agents.entry(model.agent.clone()).or_default();
        agent.input_tokens += model.input_tokens;
        agent.output_tokens += model.output_tokens;
        agent.cached_tokens += model.cached_tokens;
    }
    for thread in threads {
        let agent = agents
            .entry(thread.agent.as_deref().map_or_else(|| "unknown".to_owned(), agent_key))
            .or_default();
        agent.tool_calls += thread.tool_calls;
        agent.tool_errors += thread.tool_errors;
        agent.prompts += thread.prompts;
        agent.threads += 1;
    }
    let mut agents: Vec<AgentStats> = agents
        .into_iter()
        .map(|(name, agent)| AgentStats { agent: name, ..agent })
        .collect();
    agents.sort_by(|a, b| {
        (b.input_tokens + b.output_tokens)
            .cmp(&(a.input_tokens + a.output_tokens))
            .then_with(|| a.agent.cmp(&b.agent))
    });

    agents
}

fn tool_stats(totals: &Totals) -> Vec<ToolStats> {
    let mut tools: Vec<ToolStats> = totals
        .tools
        .iter()
        .filter(|(_, (calls, errors))| calls + errors > 0)
        .map(|(name, (calls, errors))| ToolStats {
            name: name.clone(),
            calls: *calls,
            errors: *errors,
        })
        .collect();
    tools.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.name.cmp(&b.name)));
    tools.truncate(TOP_TOOLS);

    tools
}

/// The newest sample's list of failed tool calls, of those in the range. The sample holds the
/// newest of the Box, so a range with more failures than it holds shows its newest.
fn error_stats(window: &Window, newest: Option<&ActivityRow>, titles: &BTreeMap<&str, &str>) -> Vec<ErrorStats> {
    let mut errors: Vec<ErrorStats> = newest
        .into_iter()
        .flat_map(|row| row.detail().errors.iter())
        .filter(|failed| failed.at >= window.from)
        .map(|failed| ErrorStats {
            at: failed.at,
            tool: failed.tool.clone(),
            thread_id: failed.thread.clone(),
            thread_title: failed
                .thread
                .as_deref()
                .and_then(|id| titles.get(id))
                .map(|title| (*title).to_owned()),
        })
        .collect();
    errors.sort_by_key(|error| std::cmp::Reverse(error.at));
    errors.truncate(TOP_ERRORS);

    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::box_activity::ModelTokens;

    const NOW: i64 = 1_800_000_000;

    fn at(minute: i64) -> Timestamp {
        Timestamp::from_second(NOW - 3_600 + minute * 60).unwrap()
    }

    fn window() -> Window {
        Window::new(Range::Hour, Timestamp::from_second(NOW).unwrap())
    }

    fn usage(minute: i64, cpu_ns: i64, disk_read: Option<i64>, memory: i64) -> UsageRow {
        UsageRow {
            at: at(minute),
            minutes: 1,
            cpu_ns,
            cpu_allowance_ns: 2_000_000_000,
            memory_bytes: memory,
            memory_min_bytes: memory,
            memory_max_bytes: memory,
            memory_peak_bytes: None,
            memory_limit_bytes: 4 << 30,
            processes: Some(5),
            disk_read_bytes: disk_read,
            disk_write_bytes: None,
            net_rx_bytes: Some(minute * 1000),
            net_tx_bytes: None,
        }
    }

    fn activity(minute: i64, calls: i64, tokens: i64) -> ActivityRow {
        ActivityRow {
            at: Some(at(minute)),
            minutes: 1,
            tool_calls: calls,
            models_known: true,
            models: BTreeMap::from([(
                ("claude".to_owned(), "opus".to_owned()),
                ModelTokens {
                    input: tokens,
                    output: tokens / 10,
                    cached: tokens / 2,
                },
            )]),
            ..ActivityRow::default()
        }
    }

    fn compute_at(usage: &[UsageRow], activity: &[ActivityRow]) -> BoxStats {
        compute(&window(), usage, activity, Timestamp::from_second(NOW).unwrap())
    }

    fn bucket_at(stats: &BoxStats, minute: i64) -> &StatsBucket {
        stats
            .buckets
            .iter()
            .find(|bucket| bucket.at == at(minute))
            .expect("bucket")
    }

    #[test]
    fn ranges_have_their_steps_and_the_day_is_the_default() {
        let steps: Vec<_> = Range::ALL.iter().map(|range| range.step_seconds() / 60).collect();
        assert_eq!(steps, [1, 5, 15, 120, 360]);
        assert_eq!(Range::named(None), Range::Day);
        assert_eq!(Range::named(Some("nonsense")), Range::Day);
        assert_eq!(Range::named(Some("30d")), Range::Month);
        let counts: Vec<_> = Range::ALL.iter().map(|r| r.span_seconds() / r.step_seconds()).collect();
        assert_eq!(counts, [60, 72, 96, 84, 120]);
    }

    #[test]
    fn buckets_are_oldest_first_aligned_and_a_range_has_one_per_step() {
        let stats = compute_at(&[], &[]);

        assert_eq!(stats.buckets.len(), 60);
        assert_eq!(stats.buckets[0].at, at(1));
        assert_eq!(stats.buckets[59].at, at(60));
        assert!(stats.stale);
        assert_eq!(stats.sampled_at, None);
    }

    #[test]
    fn a_minute_without_a_sample_is_a_gap_and_not_zero() {
        let stats = compute_at(
            &[usage(10, 0, Some(0), 100), usage(11, 60_000_000_000, Some(6000), 100)],
            &[],
        );

        assert_eq!(bucket_at(&stats, 11).cpu_percent, Some(50.0));
        assert_eq!(bucket_at(&stats, 11).disk_read_bps, Some(100.0));
        assert_eq!(bucket_at(&stats, 12).cpu_percent, None);
        assert_eq!(bucket_at(&stats, 12).memory_bytes, None);
        assert_eq!(bucket_at(&stats, 12).disk_read_bps, None);
        assert_eq!(bucket_at(&stats, 12).tokens, None);
        assert_eq!(bucket_at(&stats, 12).tool_calls, None);
    }

    #[test]
    fn a_counter_that_went_back_gives_no_rate_for_that_interval_only() {
        let stats = compute_at(
            &[
                usage(10, 90_000_000_000, Some(9000), 1),
                usage(11, 1000, Some(10), 1),
                usage(12, 2000, Some(70), 1),
            ],
            &[],
        );

        assert_eq!(bucket_at(&stats, 11).disk_read_bps, None);
        assert_eq!(bucket_at(&stats, 11).cpu_percent, None);
        assert_eq!(bucket_at(&stats, 12).disk_read_bps, Some(1.0));
        assert_eq!(stats.totals.disk_read_bytes, 60);
    }

    #[test]
    fn two_samples_further_apart_than_three_spans_make_no_interval() {
        let near = compute_at(
            &[usage(10, 0, Some(0), 1), usage(13, 180_000_000_000, Some(180), 1)],
            &[],
        );
        let far = compute_at(
            &[usage(10, 0, Some(0), 1), usage(14, 240_000_000_000, Some(240), 1)],
            &[],
        );

        assert_eq!(bucket_at(&near, 13).disk_read_bps, Some(1.0));
        assert_eq!(bucket_at(&far, 14).disk_read_bps, None);
        assert_eq!(far.totals.cpu_percent, None);
    }

    #[test]
    fn a_compacted_row_counts_with_its_span_for_the_average_and_the_gap() {
        let mut first = usage(0, 0, Some(0), 100);
        let mut second = usage(15, 900_000_000_000, Some(900), 300);
        second.minutes = 15;
        second.memory_min_bytes = 50;
        first.minutes = 15;
        let stats = compute(
            &Window::new(Range::Day, Timestamp::from_second(NOW).unwrap()),
            &[first, second],
            &[],
            Timestamp::from_second(NOW).unwrap(),
        );
        let bucket = stats
            .buckets
            .iter()
            .find(|b| b.disk_read_bps.is_some())
            .expect("bucket");

        assert_eq!(bucket.disk_read_bps, Some(1.0));
        assert_eq!(bucket.memory_min_bytes, Some(50));
        assert_eq!(bucket.memory_bytes, Some(300));
    }

    #[test]
    fn tokens_per_agent_and_model_are_the_growth_and_a_reset_adds_nothing() {
        let stats = compute_at(
            &[],
            &[
                activity(10, 5, 1000),
                activity(11, 9, 3000),
                activity(12, 2, 100),
                activity(13, 4, 600),
            ],
        );

        assert_eq!(
            bucket_at(&stats, 11).tokens,
            Some(BTreeMap::from([("claude/opus".to_owned(), 2200)]))
        );
        assert_eq!(bucket_at(&stats, 11).tool_calls, Some(4));
        assert_eq!(bucket_at(&stats, 12).tokens, Some(BTreeMap::new()));
        assert_eq!(bucket_at(&stats, 12).tool_calls, None);
        assert_eq!(
            bucket_at(&stats, 13).tokens,
            Some(BTreeMap::from([("claude/opus".to_owned(), 550)]))
        );
        assert_eq!(stats.totals.tokens, 2750);
        assert_eq!(stats.totals.input_tokens, 2500);
        assert_eq!(stats.totals.cached_tokens, 1250);
        assert_eq!(stats.totals.tool_calls, 6);
        assert_eq!(stats.models.len(), 1);
        assert_eq!(stats.agents[0].agent, "claude");
    }

    #[test]
    fn tokens_after_a_row_from_before_models_were_stored_start_over() {
        let mut legacy = activity(10, 0, 0);
        legacy.models = BTreeMap::new();
        legacy.models_known = false;
        let stats = compute_at(&[], &[legacy, activity(11, 0, 9000), activity(12, 0, 9500)]);

        assert_eq!(bucket_at(&stats, 11).tokens, None);
        assert_eq!(
            bucket_at(&stats, 12).tokens,
            Some(BTreeMap::from([("claude/opus".to_owned(), 550)]))
        );
    }

    #[test]
    fn a_session_run_without_t3_is_no_t3_thread() {
        let threads = t3_threads(r#"{"thr": {"title": "Fix"}, "native": {"title": "Alone", "direct": true}}"#);
        assert_eq!(threads.keys().collect::<Vec<_>>(), ["thr"]);
    }

    #[test]
    fn threads_tools_and_agents_add_up_what_grew_in_the_range() {
        let thread = |calls, errors, prompts| Thread {
            title: "Fix".to_owned(),
            agent: Some("claudeAgent".to_owned()),
            tool_calls: calls,
            tool_errors: errors,
            prompts,
            last_at: Some(at(12)),
            ..Thread::default()
        };
        let mut before = activity(10, 0, 0);
        before.detail = Some(Arc::new(Detail {
            threads: BTreeMap::from([("t1".to_owned(), thread(1, 0, 1))]),
            tools: BTreeMap::from([("Read".to_owned(), ToolCount { calls: 1, errors: 0 })]),
            errors: Vec::new(),
        }));
        let mut after = activity(12, 0, 0);
        let mut detail = Detail::default();
        detail.threads.insert("t1".to_owned(), thread(4, 1, 2));
        detail.threads.insert(
            "t2".to_owned(),
            Thread {
                agent: None,
                last_at: None,
                ..thread(0, 0, 0)
            },
        );
        detail
            .tools
            .insert("Read".to_owned(), ToolCount { calls: 4, errors: 1 });
        detail
            .tools
            .insert("Bash".to_owned(), ToolCount { calls: 2, errors: 0 });
        detail.errors = vec![
            FailedTool {
                at: at(11),
                tool: "Read".to_owned(),
                thread: Some("t1".to_owned()),
            },
            FailedTool {
                at: at(-500),
                tool: "Old".to_owned(),
                thread: None,
            },
        ];
        after.detail = Some(Arc::new(detail));
        let stats = compute_at(&[], &[before, after]);

        assert_eq!(stats.threads.len(), 1);
        assert_eq!(
            (
                stats.threads[0].tool_calls,
                stats.threads[0].tool_errors,
                stats.threads[0].prompts
            ),
            (3, 1, 1)
        );
        assert_eq!(
            stats
                .tools
                .iter()
                .map(|t| (t.name.as_str(), t.calls, t.errors))
                .collect::<Vec<_>>(),
            [("Read", 3, 1), ("Bash", 2, 0)]
        );
        assert_eq!(
            (
                stats.agents[0].agent.as_str(),
                stats.agents[0].tool_calls,
                stats.agents[0].threads
            ),
            ("claude", 3, 1)
        );
        assert_eq!(stats.errors.len(), 1);
        assert_eq!(stats.errors[0].thread_title.as_deref(), Some("Fix"));
    }

    fn detail_of(calls: i64, title: &str) -> Option<Arc<Detail>> {
        Some(Arc::new(Detail {
            threads: BTreeMap::from([(
                "t1".to_owned(),
                Thread {
                    title: title.to_owned(),
                    agent: Some("claudeAgent".to_owned()),
                    tool_calls: calls,
                    last_at: Some(at(12)),
                    ..Thread::default()
                },
            )]),
            tools: BTreeMap::from([("Read".to_owned(), ToolCount { calls, errors: 0 })]),
            errors: vec![FailedTool {
                at: at(11),
                tool: "Read".to_owned(),
                thread: Some("t1".to_owned()),
            }],
        }))
    }

    #[test]
    fn a_row_that_stored_no_detail_repeats_the_one_before_it() {
        let mut rows: Vec<_> = (10..14).map(|minute| activity(minute, 0, 0)).collect();
        rows[0].detail = detail_of(1, "Fix");
        rows[3].detail = detail_of(5, "Fix");
        let stats = compute_at(&[], &rows);

        assert_eq!(stats.threads.len(), 1);
        assert_eq!(stats.threads[0].tool_calls, 4);
        assert_eq!(stats.tools[0].calls, 4);
    }

    #[test]
    fn the_newest_row_without_detail_still_names_the_threads_and_errors_of_the_one_before() {
        let mut rows: Vec<_> = (10..13).map(|minute| activity(minute, 0, 0)).collect();
        rows[0].detail = detail_of(1, "Fix");
        let stats = compute_at(&[], &rows);

        assert_eq!(
            stats.threads.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
            ["Fix"]
        );
        assert_eq!(stats.threads[0].tool_calls, 0);
        assert_eq!(stats.errors.len(), 1);
        assert_eq!(stats.errors[0].thread_title.as_deref(), Some("Fix"));
    }

    #[test]
    fn a_range_whose_first_row_has_no_detail_and_no_carried_one_has_none() {
        let rows: Vec<_> = (10..13).map(|minute| activity(minute, 0, 0)).collect();
        let stats = compute_at(&[], &rows);

        assert!(stats.threads.is_empty());
        assert!(stats.tools.is_empty());
        assert!(stats.errors.is_empty());
    }

    #[test]
    fn a_thread_in_t3_names_its_agent_as_the_tokens_do() {
        assert_eq!(agent_key("claudeAgent"), "claude");
        assert_eq!(agent_key("codex"), "codex");
        assert_eq!(agent_key("antigravity"), "agy");
        assert_eq!(agent_key("Agent"), "agent");
    }

    #[test]
    fn memory_peak_and_limit_come_from_the_samples() {
        let mut row = usage(10, 0, None, 100);
        row.memory_peak_bytes = Some(900);
        let stats = compute_at(&[row, usage(11, 0, None, 300)], &[]);

        assert_eq!(stats.memory_peak_bytes, Some(900));
        assert_eq!(stats.memory_limit_bytes, Some(4 << 30));
        assert_eq!(stats.totals.memory_bytes, Some(200));
        assert!(
            !compute(
                &window(),
                &[usage(59, 0, None, 1)],
                &[],
                Timestamp::from_second(NOW).unwrap()
            )
            .stale
        );
    }
}
