//! How long the samples are kept (#427): a day of minute rows, 15-minute buckets for 30 days,
//! compaction that a second run leaves alone.

use app::actions::{box_activity, box_usage};
use app::models::{BoxActivitySample, BoxUsageSample};
use laravel::model::row;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp};

const GIB: i64 = 1 << 30;

fn simulated_app() -> Application {
    app::testing::configure().create()
}

fn now() -> Timestamp {
    Timestamp::from(laravel::now())
}

fn usage(box_id: Option<u64>, at: Timestamp, counter: i64, memory: i64) -> app::models::BoxUsageSampleRow {
    row!(BoxUsageSample {
        machine: "box",
        box_id: box_id,
        sampled_at: at,
        cpu_ns: counter,
        cpu_allowance_ns: 1_000_000_000_i64,
        memory_bytes: memory,
        memory_limit_bytes: 4 * GIB,
        memory_min_bytes: Some(memory),
        memory_max_bytes: Some(memory),
        memory_peak_bytes: Some(memory + 7),
        processes: Some(10),
        disk_read_bytes: Some(counter * 2),
        disk_write_bytes: None::<i64>,
        net_rx_bytes: Some(counter * 3),
        net_tx_bytes: None::<i64>,
    })
}

fn activity(box_id: u64, at: Timestamp, tokens: i64) -> app::models::BoxActivitySampleRow {
    row!(BoxActivitySample {
        machine: format!("box-{box_id}"),
        box_id: Some(box_id),
        sampled_at: at,
        input_tokens: tokens,
        output_tokens: 0_i64,
        tool_calls: tokens,
        tool_errors: 0_i64,
        prompts: 0_i64,
        agents: "{}",
        last_prompt_at: None::<Timestamp>,
        last_prompt: None::<String>,
        last_tool_at: None::<Timestamp>,
        last_tool_kind: None::<String>,
        last_tool: None::<String>,
        last_tool_failed: false,
    })
}

/// An activity row that stores `threads` (with tools and errors), or none: unchanged.
fn detailed(box_id: u64, at: Timestamp, tokens: i64, threads: Option<&str>) -> app::models::BoxActivitySampleRow {
    row!(BoxActivitySample {
        machine: format!("box-{box_id}"),
        box_id: Some(box_id),
        sampled_at: at,
        input_tokens: tokens,
        output_tokens: 0_i64,
        tool_calls: tokens,
        tool_errors: 0_i64,
        prompts: 0_i64,
        agents: "{}",
        last_prompt_at: None::<Timestamp>,
        last_prompt: None::<String>,
        last_tool_at: None::<Timestamp>,
        last_tool_kind: None::<String>,
        last_tool: None::<String>,
        last_tool_failed: false,
        threads: threads.map(str::to_owned),
        tools: threads.map(|_| "{}".to_owned()),
        errors: threads.map(|_| "[]".to_owned()),
    })
}

/// The start of a bucket that lies wholly before the cutoff.
fn old_bucket() -> Timestamp {
    box_usage::compaction_cutoff(now()) - SignedDuration::from_mins(30)
}

fn minute(start: Timestamp, minutes: i64) -> Timestamp {
    start + SignedDuration::from_mins(minutes)
}

async fn usage_keys() -> laravel::Result<Vec<(u64, i64, i64)>> {
    Ok(BoxUsageSample::all()
        .await?
        .iter()
        .map(|r| (r.id, r.memory_bytes, r.minutes))
        .collect())
}

#[laravel::test(app = simulated_app)]
async fn a_day_old_bucket_becomes_one_row_with_the_last_counters_and_the_memory_extremes(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_second();
    let start = old_bucket();
    let rows: Vec<_> = (0..15)
        .map(|m| usage(Some(1), minute(start, m), 1000 + m, (100 + m) * 1024))
        .collect();
    BoxUsageSample::insert(rows).await?;
    BoxUsageSample::insert(vec![usage(Some(2), minute(start, 3), 5, 1)]).await?;

    box_usage::compact(now()).await?;

    let first = BoxUsageSample::query()
        .filter(BoxUsageSample::box_id.eq(1))
        .get()
        .await?;
    assert_eq!(first.len(), 1);
    let row = &first[0];
    assert_eq!(row.minutes, 15);
    assert_eq!(row.sampled_at, minute(start, 14));
    assert_eq!(
        (row.cpu_ns, row.disk_read_bytes, row.net_rx_bytes),
        (1014, Some(2028), Some(3042))
    );
    assert_eq!(row.memory_min_bytes, Some(100 * 1024));
    assert_eq!(row.memory_max_bytes, Some(114 * 1024));
    assert_eq!(row.memory_bytes, 107 * 1024);
    assert_eq!(row.memory_peak_bytes, Some(114 * 1024 + 7));
    assert_eq!(row.processes, Some(10));
    assert_eq!(row.disk_write_bytes, None);
    let other = BoxUsageSample::query()
        .filter(BoxUsageSample::box_id.eq(2))
        .get()
        .await?;
    assert_eq!((other.len(), other[0].minutes), (1, 15));

    let before = usage_keys().await?;
    box_usage::compact(now()).await?;
    assert_eq!(before, usage_keys().await?);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_last_day_stays_minute_rows_and_a_bucket_across_the_cutoff_is_left_whole(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_second();
    let cutoff = box_usage::compaction_cutoff(now());
    BoxUsageSample::insert(vec![
        usage(Some(1), minute(cutoff, -1), 1, GIB),
        usage(Some(1), minute(cutoff, 1), 2, GIB),
        usage(Some(1), minute(now(), -60), 3, GIB),
    ])
    .await?;

    box_usage::compact(now()).await?;

    let minutes: Vec<i64> = BoxUsageSample::all().await?.iter().map(|r| r.minutes).collect();
    assert_eq!(minutes, [15, 1, 1]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn rows_older_than_thirty_days_go_and_rows_of_no_box_go_after_the_hour(app: Application) -> laravel::Result<()> {
    app.freeze_second();
    let unkeyed = usage(None, minute(now(), -120), 9, GIB);
    BoxUsageSample::insert(vec![
        usage(Some(1), minute(now(), -31 * 24 * 60), 1, GIB),
        usage(Some(1), minute(now(), -29 * 24 * 60), 2, GIB),
        unkeyed,
    ])
    .await?;

    box_usage::compact(now()).await?;

    let counters: Vec<i64> = BoxUsageSample::all().await?.iter().map(|r| r.cpu_ns).collect();
    assert_eq!(counters, [2]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn activity_keeps_the_last_row_of_a_bucket_and_a_second_run_changes_nothing(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_second();
    let start = old_bucket();
    BoxActivitySample::insert(
        (0..15)
            .map(|m| activity(1, minute(start, m), 100 + m))
            .collect::<Vec<_>>(),
    )
    .await?;
    BoxActivitySample::insert(vec![
        activity(1, minute(now(), -5), 7),
        activity(1, minute(now(), -40 * 24 * 60), 1),
    ])
    .await?;
    let keys = || async {
        Ok::<_, laravel::Error>(
            BoxActivitySample::all()
                .await?
                .iter()
                .map(|r| (r.id, r.input_tokens, r.minutes))
                .collect::<Vec<_>>(),
        )
    };

    box_activity::compact(now()).await?;
    let first = keys().await?;
    box_activity::compact(now()).await?;

    assert_eq!(
        first.iter().map(|r| (r.1, r.2)).collect::<Vec<_>>(),
        [(114, 15), (7, 1)]
    );
    assert_eq!(first, keys().await?);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn compaction_keeps_the_newest_stored_detail_of_a_bucket_on_the_row_it_keeps(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_second();
    let start = old_bucket();
    let mut rows: Vec<_> = (0..15)
        .map(|m| {
            let threads = match m {
                3 => Some(r#"{"early":{}}"#),
                9 => Some(r#"{"late":{}}"#),
                _ => None,
            };
            detailed(1, minute(start, m), m, threads)
        })
        .collect();
    let next = minute(start, 15);
    rows.extend((0..15).map(|m| detailed(1, minute(next, m), 100 + m, None)));
    let own = minute(start, -30);
    rows.extend((0..15).map(|m| detailed(2, minute(own, m), m, (m == 14).then_some(r#"{"own":{}}"#))));
    rows.extend((0..15).map(|m| detailed(2, minute(own, 15 + m), m, (m == 0).then_some(r#"{"newer":{}}"#))));
    BoxActivitySample::insert(rows).await?;

    box_activity::compact(now()).await?;
    let kept = |box_id: u64| async move {
        Ok::<_, laravel::Error>(
            BoxActivitySample::query()
                .filter(BoxActivitySample::box_id.eq(box_id))
                .order_by(BoxActivitySample::sampled_at)
                .get()
                .await?
                .into_iter()
                .map(|row| (row.minutes, row.input_tokens, row.threads))
                .collect::<Vec<_>>(),
        )
    };
    let first = (kept(1).await?, kept(2).await?);
    box_activity::compact(now()).await?;

    assert_eq!(first.0, [(15, 14, Some(r#"{"late":{}}"#.to_owned())), (15, 114, None),]);
    assert_eq!(
        first.1,
        [
            (15, 14, Some(r#"{"own":{}}"#.to_owned())),
            (15, 14, Some(r#"{"newer":{}}"#.to_owned())),
        ]
    );
    assert_eq!((kept(1).await?, kept(2).await?), first);

    Ok(())
}
