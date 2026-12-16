//! CPU and memory of the running Boxes (#423). The scheduler samples the Launch Project with one
//! `sc stats` a minute and keeps an hour of samples; the Box list reads only the samples, so no
//! page waits for or fails on Sandcastle.

use laravel::model::row;
use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::actions::box_activity;
use crate::actions::sc::{self, InstanceUsage};
use crate::models::BoxUsageSample;

/// How long samples are kept: the sparkline's span.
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
/// the same time. Only a sample that worked prunes, so when `sc` fails the last samples stay
/// and turn stale, and nothing grows. Then the agents' activity of each running Box, which
/// skips a Box it cannot read and never undoes the usage written before it.
pub async fn sample() -> laravel::Result<()> {
    let instances = sc::usage().await?;
    let now = Timestamp::from(laravel::now());
    let running: Vec<String> = instances
        .iter()
        .filter(|instance| instance.state == "running")
        .map(|instance| instance.name.clone())
        .collect();
    let rows: Vec<_> = instances
        .iter()
        .filter_map(Reading::of)
        .map(|reading| {
            row!(BoxUsageSample {
                machine: reading.machine,
                sampled_at: now,
                cpu_ns: reading.cpu_ns,
                cpu_allowance_ns: reading.cpu_allowance_ns,
                memory_bytes: reading.memory_bytes,
                memory_limit_bytes: reading.memory_limit_bytes,
            })
        })
        .collect();
    if !rows.is_empty() {
        BoxUsageSample::insert(rows).await?;
    }
    BoxUsageSample::query()
        .filter(BoxUsageSample::sampled_at.lt(now - HISTORY))
        .delete()
        .await?;
    box_activity::prune(now).await?;

    box_activity::sample(running, now).await
}

/// The Box's CPU and memory over the last hour, from the stored samples alone. `None` when the
/// Box has none.
pub async fn of(machine: &str) -> laravel::Result<Option<BoxUsage>> {
    let samples = BoxUsageSample::query()
        .filter(BoxUsageSample::machine.eq(machine))
        .order_by(BoxUsageSample::sampled_at)
        .order_by(BoxUsageSample::id)
        .get()
        .await?;
    let samples: Vec<Sample> = samples.iter().map(Sample::from).collect();

    Ok(summarize(&samples, Timestamp::from(laravel::now())))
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

    #[test]
    fn a_box_without_samples_has_no_usage() {
        assert_eq!(summarize(&[], at(0)), None);
    }
}
