//! Samples for the statistics pages (#427), written straight to the tables.

use app::models::{BoxActivitySample, BoxUsageSample};
use laravel::model::row;
use laravel::time::{SignedDuration, Timestamp};
use serde_json::json;

pub const THREAD_TITLE: &str = "Fix the flaky test";

/// Three minute rows of `box_id` ending a minute ago: half the CPU allowance, 100 bytes a second
/// of disk reads, `scale` thousand input tokens and `scale * 4` tool calls in the two intervals.
pub async fn seed(box_id: u64, scale: i64) -> laravel::Result<()> {
    let now = Timestamp::from(laravel::now());
    let usage: Vec<_> = (0..3_i64)
        .map(|n| {
            row!(BoxUsageSample {
                machine: format!("box-{box_id}"),
                box_id: Some(box_id),
                sampled_at: now - SignedDuration::from_mins(3 - n),
                cpu_ns: n * 60_000_000_000,
                cpu_allowance_ns: 2_000_000_000_i64,
                memory_bytes: 1_i64 << 30,
                memory_limit_bytes: 4_i64 << 30,
                memory_min_bytes: Some(1_i64 << 30),
                memory_max_bytes: Some(1_i64 << 30),
                memory_peak_bytes: Some(2_i64 << 30),
                processes: Some(12),
                disk_read_bytes: Some(n * 6_000),
                disk_write_bytes: None::<i64>,
                net_rx_bytes: Some(n * 600),
                net_tx_bytes: Some(0_i64),
            })
        })
        .collect();
    BoxUsageSample::insert(usage).await?;
    let activity: Vec<_> = (0..3_i64)
        .map(|n| {
            let tokens = n * scale * 1_000;
            let calls = n * scale * 4;
            row!(BoxActivitySample {
                machine: format!("box-{box_id}"),
                box_id: Some(box_id),
                sampled_at: now - SignedDuration::from_mins(3 - n),
                input_tokens: tokens,
                output_tokens: tokens / 10,
                tool_calls: calls,
                tool_errors: n,
                prompts: n,
                agents: json!({"claude": {"input": tokens, "output": tokens / 10}}).to_string(),
                last_prompt_at: None::<Timestamp>,
                last_prompt: None::<String>,
                last_tool_at: None::<Timestamp>,
                last_tool_kind: None::<String>,
                last_tool: None::<String>,
                last_tool_failed: false,
                models: json!({"claude": {"claude-opus-5-5": {"input": tokens, "output": tokens / 10, "cached": tokens / 2}}}).to_string(),
                threads: json!({"t-1": {"title": THREAD_TITLE, "agent": "claudeAgent", "tool_calls": calls, "tool_errors": n, "prompts": n, "last_at": now.to_string()}}).to_string(),
                tools: json!({"Read": {"calls": calls, "errors": n}}).to_string(),
                errors: json!([{"at": now.to_string(), "tool": "Read", "thread": "t-1"}]).to_string(),
            })
        })
        .collect();
    BoxActivitySample::insert(activity).await?;

    Ok(())
}
