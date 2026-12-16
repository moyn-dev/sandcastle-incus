use laravel::model::model;
use laravel::time::Timestamp;

/// One reading of the agents' activity on a running Box, as `activity.py` printed it, with the
/// texts redacted. The sampler writes one row per running Box each minute beside its
/// `BoxUsageSample` and keeps an hour of them (`actions::box_activity`).
#[model(table = "box_activity_samples")]
pub struct BoxActivitySample {
    pub id: u64,
    pub machine: String,
    pub sampled_at: Timestamp,
    /// The counters count since the Box was made, over all its Launches.
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub prompts: i64,
    /// JSON: each agent seen, by name, with its `input` and `output` tokens.
    pub agents: String,
    pub last_prompt_at: Option<Timestamp>,
    /// Redacted.
    pub last_prompt: Option<String>,
    pub last_tool_at: Option<Timestamp>,
    pub last_tool_kind: Option<String>,
    /// Redacted.
    pub last_tool: Option<String>,
    pub last_tool_failed: bool,
}
