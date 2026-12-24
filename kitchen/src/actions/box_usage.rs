//! CPU and memory of the running Boxes (#423). The scheduler samples the Launch Project with one
//! `sc stats` a minute and keeps an hour of samples; the Box list reads only the samples, so no
//! page waits for or fails on Sandcastle.

use std::collections::HashMap;

use laravel::model::{row, update};
use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::actions::box_activity;
use crate::actions::sc::{self, InstanceUsage};
use crate::models::{BoxRecord, BoxUsageSample};

/// How far back the Box list reads: the sparkline's span.
pub const HISTORY: SignedDuration = SignedDuration::from_mins(60);
/// A Box whose newest sample is older than this is shown as stale.
pub const STALE_AFTER: SignedDuration = SignedDuration::from_mins(3);
/// The CPU time of one core per second, the allowance when Incus names none.
const ONE_CORE_NS: f64 = 1e9;

/// What the Box list shows of a Box's CPU and memory.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BoxUsage {
    /// Oldest first, about one a minute for the last hour.
    pub points: Vec<UsagePoint>,
    pub memory_limit_bytes: i64,
    /// When the newest sample was taken.
    pub sampled_at: Timestamp,
    /// The newest sample is older than `STALE_AFTER`: sampling has failed since.
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsagePoint {
    pub at: Timestamp,
    /// Share of the Box's CPU allowance used since the sample before. `None` where there is no
    /// sample before it to compare with, or the Box restarted between the two.
    pub cpu_percent: Option<f64>,
    pub memory_bytes: i64,
}

/// One `sc stats` of the Launch Project, written as one sample per running instance, all at
/// the same time, for the Boxes that have a record. Only a sample that worked compacts, so when
/// `sc` fails the last samples stay and turn stale, and nothing grows. Then the agents' activity of each running Box, which
/// skips a Box it cannot read and never undoes the usage written before it.
pub async fn sample() -> laravel::Result<()> {
    let instances = sc::usage().await?;
    let now = Timestamp::from(laravel::now());
    let running: Vec<String> = instances
        .iter()
        .filter(|instance| instance.state == "running")
        .map(|instance| instance.name.clone())
        .collect();
    let ids: HashMap<String, u64> = if running.is_empty() {
        HashMap::new()
    } else {
        BoxRecord::query()
            .filter(BoxRecord::machine.is_in(running.clone()))
            .get()
            .await?
            .into_iter()
            .map(|record| (record.machine, record.id))
            .collect()
    };
    let rows: Vec<_> = instances
        .iter()
        .filter_map(Reading::of)
        .filter_map(|reading| Some((*ids.get(&reading.machine)?, reading)))
        .map(|(box_id, reading)| {
            row!(BoxUsageSample {
                machine: reading.machine,
                box_id: Some(box_id),
                sampled_at: now,
                cpu_ns: reading.cpu_ns,
                cpu_allowance_ns: reading.cpu_allowance_ns,
                memory_bytes: reading.memory_bytes,
                memory_limit_bytes: reading.memory_limit_bytes,
                memory_min_bytes: Some(reading.memory_bytes),
                memory_max_bytes: Some(reading.memory_bytes),
                memory_peak_bytes: reading.memory_peak_bytes,
                processes: reading.processes,
                disk_read_bytes: reading.disk_read_bytes,
                disk_write_bytes: reading.disk_write_bytes,
                net_rx_bytes: reading.net_rx_bytes,
                net_tx_bytes: reading.net_tx_bytes,
            })
        })
        .collect();
    if !rows.is_empty() {
        BoxUsageSample::insert(rows).await?;
    }
    compact(now).await?;
    box_activity::compact(now).await?;

    box_activity::sample(running, now).await
}

/// The retention, run only after a sample that worked: minute rows stay for [`MINUTE_ROWS`];
/// older ones become one row per Box per 15-minute bucket (aligned to the epoch, only buckets
/// wholly before the cutoff), kept for [`KEEP`]. A bucket that is one 15-minute row already is
/// not touched, so a second run changes nothing. Counters keep the bucket's last row, memory its
/// minimum, maximum and average weighted by `minutes`, the peak its maximum.
pub async fn compact(now: Timestamp) -> laravel::Result<()> {
    BoxUsageSample::query()
        .filter(BoxUsageSample::box_id.is_null() & BoxUsageSample::sampled_at.lt(now - HISTORY))
        .delete()
        .await?;
    let rows = BoxUsageSample::query()
        .filter(BoxUsageSample::sampled_at.lt(compaction_cutoff(now)) & BoxUsageSample::minutes.lt(BUCKET_MINUTES))
        .order_by(BoxUsageSample::box_id)
        .order_by(BoxUsageSample::sampled_at)
        .order_by(BoxUsageSample::id)
        .get()
        .await?;
    for mut bucket in by_bucket(rows, |row| (row.box_id, row.sampled_at)) {
        let merged = merge(&bucket.iter().map(Gauges::from).collect::<Vec<_>>());
        let Some(last) = bucket.pop() else { continue };
        update!(BoxUsageSample::query().filter(BoxUsageSample::id.eq(last.id)) {
            minutes: BUCKET_MINUTES,
            memory_bytes: merged.memory_bytes,
            memory_min_bytes: Some(merged.memory_min_bytes),
            memory_max_bytes: Some(merged.memory_max_bytes),
            memory_peak_bytes: merged.memory_peak_bytes,
            processes: merged.processes,
        })
        .await?;
        let others: Vec<u64> = bucket.iter().map(|row| row.id).collect();
        BoxUsageSample::query()
            .filter(BoxUsageSample::id.is_in(others))
            .delete()
            .await?;
    }
    BoxUsageSample::query()
        .filter(BoxUsageSample::sampled_at.lt(now - KEEP))
        .delete()
        .await?;

    Ok(())
}

/// Removes every sample of a Box, usage and activity: its archive expired.
pub async fn forget(box_id: u64) -> laravel::Result<()> {
    BoxUsageSample::query()
        .filter(BoxUsageSample::box_id.eq(box_id))
        .delete()
        .await?;
    crate::models::BoxActivitySample::query()
        .filter(crate::models::BoxActivitySample::box_id.eq(box_id))
        .delete()
        .await?;

    Ok(())
}

/// Minutes a compacted row stands for.
pub const BUCKET_MINUTES: i64 = 15;
/// Minute rows are kept this long.
pub const MINUTE_ROWS: SignedDuration = SignedDuration::from_hours(24);
/// Compacted rows are kept this long.
pub const KEEP: SignedDuration = SignedDuration::from_hours(24 * 30);

/// Rows before this are compacted: a bucket boundary at or before `now - MINUTE_ROWS`, so only
/// buckets wholly older than that are touched.
pub fn compaction_cutoff(now: Timestamp) -> Timestamp {
    let width = BUCKET_MINUTES * 60;
    let at = (now - MINUTE_ROWS).as_second();

    Timestamp::from_second(at.div_euclid(width) * width).unwrap_or(now)
}

/// `rows`, which are ordered by Box and time, split into one group per Box and 15-minute bucket.
pub fn by_bucket<T>(rows: Vec<T>, key: impl Fn(&T) -> (Option<u64>, Timestamp)) -> Vec<Vec<T>> {
    let width = BUCKET_MINUTES * 60;
    type Group<T> = ((Option<u64>, i64), Vec<T>);
    let mut groups: Vec<Group<T>> = Vec::new();
    for row in rows {
        let (box_id, at) = key(&row);
        let wanted = (box_id, at.as_second().div_euclid(width));
        match groups.last_mut() {
            Some((have, group)) if *have == wanted => group.push(row),
            _ => groups.push((wanted, vec![row])),
        }
    }

    groups.into_iter().map(|(_, group)| group).collect()
}

/// The gauges of one row, for [`merge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gauges {
    pub minutes: i64,
    pub memory_bytes: i64,
    pub memory_min_bytes: i64,
    pub memory_max_bytes: i64,
    pub memory_peak_bytes: Option<i64>,
    pub processes: Option<i64>,
}

impl From<&BoxUsageSample> for Gauges {
    fn from(row: &BoxUsageSample) -> Self {
        Self {
            minutes: row.minutes.max(1),
            memory_bytes: row.memory_bytes,
            memory_min_bytes: row.memory_min_bytes.unwrap_or(row.memory_bytes),
            memory_max_bytes: row.memory_max_bytes.unwrap_or(row.memory_bytes),
            memory_peak_bytes: row.memory_peak_bytes,
            processes: row.processes,
        }
    }
}

/// One bucket's gauges: the average weighted by `minutes`, the extremes, the peak's maximum.
pub fn merge(rows: &[Gauges]) -> Gauges {
    let weighted = |value: fn(&Gauges) -> Option<i64>| {
        let (sum, weight) = rows
            .iter()
            .filter_map(|row| {
                Some((
                    i128::from(value(row)?) * i128::from(row.minutes),
                    i128::from(row.minutes),
                ))
            })
            .fold((0, 0), |(sum, weight), (add, minutes)| (sum + add, weight + minutes));
        (weight > 0).then(|| ((sum + weight / 2) / weight) as i64)
    };

    Gauges {
        minutes: BUCKET_MINUTES,
        memory_bytes: weighted(|row| Some(row.memory_bytes)).unwrap_or_default(),
        memory_min_bytes: rows.iter().map(|row| row.memory_min_bytes).min().unwrap_or_default(),
        memory_max_bytes: rows.iter().map(|row| row.memory_max_bytes).max().unwrap_or_default(),
        memory_peak_bytes: rows.iter().filter_map(|row| row.memory_peak_bytes).max(),
        processes: weighted(|row| row.processes),
    }
}

/// The Box's CPU and memory over the last hour, from the stored samples alone. `None` when the
/// Box has none.
pub async fn of(box_id: u64) -> laravel::Result<Option<BoxUsage>> {
    let now = Timestamp::from(laravel::now());
    let samples = BoxUsageSample::query()
        .filter(BoxUsageSample::box_id.eq(box_id) & BoxUsageSample::sampled_at.ge(now - HISTORY))
        .order_by(BoxUsageSample::sampled_at)
        .order_by(BoxUsageSample::id)
        .get()
        .await?;
    let samples: Vec<Sample> = samples.iter().map(Sample::from).collect();

    Ok(summarize(&samples, now))
}

/// The last hour's samples of some Boxes, kept between the frames of one Dashboard stream (#567):
/// they are read again only when a sample was stored since, or the Boxes changed. Which of them
/// count, and what they show, is decided by the time of each frame.
pub struct History<S> {
    /// The Boxes read, and the newest sample id of the table then.
    read: Option<(Vec<u64>, Option<i64>)>,
    samples: HashMap<u64, Vec<S>>,
}

impl<S> Default for History<S> {
    fn default() -> Self {
        Self {
            read: None,
            samples: HashMap::new(),
        }
    }
}

impl<S> History<S> {
    /// The samples of `box_ids`, oldest first, from `read` when the table's newest id is not
    /// the one they were read at, and those older than an hour left out.
    pub async fn of<F>(
        &mut self,
        table: &str,
        box_ids: &[u64],
        read: impl FnOnce(Timestamp) -> F,
        sampled_at: impl Fn(&S) -> Timestamp,
    ) -> laravel::Result<&HashMap<u64, Vec<S>>>
    where
        F: Future<Output = laravel::Result<HashMap<u64, Vec<S>>>>,
    {
        let since = Timestamp::from(laravel::now()) - HISTORY;
        let mut boxes = box_ids.to_vec();
        boxes.sort_unstable();
        let newest: Option<i64> = laravel::db::table(table).max("id").await?;
        let at = Some((boxes, newest));
        if self.read != at {
            self.samples = read(since).await?;
            self.read = at;
        }
        for samples in self.samples.values_mut() {
            samples.retain(|sample| sampled_at(sample) >= since);
        }

        Ok(&self.samples)
    }
}

/// [`of`] for many Boxes, from what `history` read of them.
pub async fn of_boxes(history: &mut History<Sample>, box_ids: &[u64]) -> laravel::Result<HashMap<u64, BoxUsage>> {
    let read = |since| async move {
        let rows = BoxUsageSample::query()
            .filter(BoxUsageSample::box_id.is_in(box_ids.to_vec()) & BoxUsageSample::sampled_at.ge(since))
            .order_by(BoxUsageSample::sampled_at)
            .order_by(BoxUsageSample::id)
            .get()
            .await?;
        let mut samples: HashMap<u64, Vec<Sample>> = HashMap::new();
        for row in &rows {
            if let Some(box_id) = row.box_id {
                samples.entry(box_id).or_default().push(Sample::from(row));
            }
        }
        Ok(samples)
    };
    let now = Timestamp::from(laravel::now());

    Ok(history
        .of("box_usage_samples", box_ids, read, |sample| sample.sampled_at)
        .await?
        .iter()
        .filter_map(|(box_id, samples)| Some((*box_id, summarize(samples, now)?)))
        .collect())
}

/// The usage that `samples`, oldest first, show at `now`.
pub fn summarize(samples: &[Sample], now: Timestamp) -> Option<BoxUsage> {
    let newest = samples.last()?;
    let first = samples.first().map(|sample| UsagePoint {
        at: sample.sampled_at,
        cpu_percent: None,
        memory_bytes: sample.memory_bytes,
    });
    let points = first
        .into_iter()
        .chain(samples.windows(2).map(|pair| UsagePoint {
            at: pair[1].sampled_at,
            cpu_percent: cpu_percent(&pair[0], &pair[1]),
            memory_bytes: pair[1].memory_bytes,
        }))
        .collect();

    Some(BoxUsage {
        points,
        memory_limit_bytes: newest.memory_limit_bytes,
        sampled_at: newest.sampled_at,
        stale: now.duration_since(newest.sampled_at) > STALE_AFTER,
    })
}

/// The CPU used between two samples as a share of what the Box may use in that time.
pub fn cpu_percent(before: &Sample, after: &Sample) -> Option<f64> {
    let seconds = after.sampled_at.duration_since(before.sampled_at).as_secs_f64();
    let used_ns = after.cpu_ns - before.cpu_ns;
    if seconds <= 0.0 || used_ns < 0 {
        return None;
    }
    let allowance_ns = match after.cpu_allowance_ns {
        0 => ONE_CORE_NS,
        allowance => allowance as f64,
    };

    Some(used_ns as f64 / (seconds * allowance_ns) * 100.0)
}

/// One stored sample of a Box, as the reading works with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    pub sampled_at: Timestamp,
    pub cpu_ns: i64,
    pub cpu_allowance_ns: i64,
    pub memory_bytes: i64,
    pub memory_limit_bytes: i64,
}

impl From<&BoxUsageSample> for Sample {
    fn from(row: &BoxUsageSample) -> Self {
        Self {
            sampled_at: row.sampled_at,
            cpu_ns: row.cpu_ns,
            cpu_allowance_ns: row.cpu_allowance_ns,
            memory_bytes: row.memory_bytes,
            memory_limit_bytes: row.memory_limit_bytes,
        }
    }
}

/// A running instance with every number `sc stats` reports for one.
struct Reading {
    machine: String,
    cpu_ns: i64,
    cpu_allowance_ns: i64,
    memory_bytes: i64,
    memory_limit_bytes: i64,
    memory_peak_bytes: Option<i64>,
    processes: Option<i64>,
    disk_read_bytes: Option<i64>,
    disk_write_bytes: Option<i64>,
    net_rx_bytes: Option<i64>,
    net_tx_bytes: Option<i64>,
}

impl Reading {
    fn of(instance: &InstanceUsage) -> Option<Self> {
        if instance.state != "running" {
            return None;
        }

        Some(Self {
            machine: instance.name.clone(),
            cpu_ns: instance.cpu_usage_ns?,
            cpu_allowance_ns: instance.cpu_allowance_ns.unwrap_or(0),
            memory_bytes: instance.memory_usage_bytes?,
            memory_limit_bytes: instance.memory_limit_bytes?,
            memory_peak_bytes: instance.memory_peak_bytes,
            processes: instance.processes,
            disk_read_bytes: instance.disk_read_bytes,
            disk_write_bytes: instance.disk_write_bytes,
            net_rx_bytes: instance.network_rx_bytes,
            net_tx_bytes: instance.network_tx_bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn sample(second: i64, cpu_ns: i64, cpu_allowance_ns: i64) -> Sample {
        Sample {
            sampled_at: at(second),
            cpu_ns,
            cpu_allowance_ns,
            memory_bytes: 1 << 30,
            memory_limit_bytes: 4 << 30,
        }
    }

    #[test]
    fn cpu_is_the_time_used_over_the_time_allowed_between_two_samples() {
        // Two of four cores for a minute: half the allowance.
        let percent = cpu_percent(
            &sample(0, 0, 4_000_000_000),
            &sample(60, 120_000_000_000, 4_000_000_000),
        );

        assert_eq!(percent, Some(50.0));
    }

    #[test]
    fn an_unknown_allowance_counts_as_one_core() {
        let percent = cpu_percent(&sample(0, 0, 0), &sample(60, 30_000_000_000, 0));

        assert_eq!(percent, Some(50.0));
    }

    #[test]
    fn a_counter_that_went_back_after_a_restart_gives_no_cpu() {
        assert_eq!(cpu_percent(&sample(0, 90_000_000_000, 0), &sample(60, 1_000, 0)), None);
    }

    #[test]
    fn two_samples_at_one_time_give_no_cpu() {
        assert_eq!(cpu_percent(&sample(60, 0, 0), &sample(60, 1_000, 0)), None);
    }

    #[test]
    fn the_first_point_has_no_cpu_and_the_newest_sample_names_the_limit_and_time() {
        let mut newest = sample(60, 60_000_000_000, 0);
        newest.memory_limit_bytes = 8 << 30;
        let usage = summarize(&[sample(0, 0, 0), newest], at(60)).expect("usage");

        assert_eq!(usage.points.len(), 2);
        assert_eq!(usage.points[0].cpu_percent, None);
        assert_eq!(usage.points[1].cpu_percent, Some(100.0));
        assert_eq!(usage.memory_limit_bytes, 8 << 30);
        assert_eq!(usage.sampled_at, at(60));
        assert!(!usage.stale);
    }

    #[test]
    fn usage_is_stale_once_the_newest_sample_is_older_than_three_minutes() {
        let samples = [sample(0, 0, 0)];

        assert!(!summarize(&samples, at(180)).expect("usage").stale);
        assert!(summarize(&samples, at(181)).expect("usage").stale);
    }

    fn gauges(minutes: i64, memory: i64, processes: Option<i64>) -> Gauges {
        Gauges {
            minutes,
            memory_bytes: memory,
            memory_min_bytes: memory,
            memory_max_bytes: memory,
            memory_peak_bytes: Some(memory + 5),
            processes,
        }
    }

    #[test]
    fn a_bucket_keeps_the_extremes_and_the_average_weighted_by_minutes() {
        let merged = merge(&[
            gauges(1, 100, Some(10)),
            gauges(1, 300, None),
            Gauges {
                memory_min_bytes: 50,
                ..gauges(2, 200, Some(20))
            },
        ]);

        assert_eq!(merged.minutes, 15);
        assert_eq!(merged.memory_bytes, 200);
        assert_eq!(merged.memory_min_bytes, 50);
        assert_eq!(merged.memory_max_bytes, 300);
        assert_eq!(merged.memory_peak_bytes, Some(305));
        assert_eq!(merged.processes, Some(17));
    }

    #[test]
    fn merging_what_is_merged_changes_nothing() {
        let once = merge(&[gauges(1, 100, Some(4)), gauges(1, 300, Some(8))]);

        assert_eq!(merge(&[once]), once);
    }

    #[test]
    fn rows_group_by_box_and_fifteen_minute_bucket_aligned_to_the_epoch() {
        let at = |minute: i64| Timestamp::from_second(minute * 60).unwrap();
        let rows = vec![(1, at(14)), (1, at(15)), (1, at(29)), (2, at(29)), (2, at(30))];
        let groups = by_bucket(rows, |(id, at)| (Some(*id), *at));

        let minutes: Vec<Vec<i64>> = groups
            .iter()
            .map(|group| group.iter().map(|(_, at)| at.as_second() / 60).collect())
            .collect();
        assert_eq!(minutes, [vec![14], vec![15, 29], vec![29], vec![30]]);
    }

    #[test]
    fn the_cutoff_is_a_bucket_boundary_on_or_before_a_day_ago() {
        let cutoff = compaction_cutoff(Timestamp::from_second(1_800_000_000 + 7 * 60).unwrap());

        assert_eq!(cutoff.as_second() % 900, 0);
        assert!(cutoff.as_second() <= 1_800_000_000 + 7 * 60 - 86_400);
        assert!(cutoff.as_second() > 1_800_000_000 + 7 * 60 - 86_400 - 900);
    }

    #[test]
    fn a_box_without_samples_has_no_usage() {
        assert_eq!(summarize(&[], at(0)), None);
    }
}
