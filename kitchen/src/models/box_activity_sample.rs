use laravel::model::model;
use laravel::time::Timestamp;

/// One reading of the agents' activity on a running Box, as `activity.py` printed it, with the
/// texts redacted. The sampler writes one row per running Box each minute beside its
/// `BoxUsageSample`, and the same retention keeps them (`actions::box_activity`).
#[model(table = "box_activity_samples")]
pub struct BoxActivitySample {
    pub id: u64,
    pub machine: String,
    /// The Box record the sample is for. `None` for a row from before samples were keyed.
    pub box_id: Option<u64>,
    pub sampled_at: Timestamp,
    /// The span the row stands for: 1, or 15 once compacted into its bucket's last row.
    #[default]
    pub minutes: i64,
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
    /// JSON: agent, then model, then its `input`, `output` and `cached` tokens.
    #[default]
    pub models: String,
    /// JSON: thread id, then its title (redacted), agent and counters. `threads`, `tools` and
    /// `errors` are stored together and only when one of them differs from the Box's newest
    /// stored value; `None` means unchanged, read it from the newest row before this one that
    /// has it (`box_stats`).
    pub threads: Option<String>,
    /// JSON: tool name, then its `calls` and `errors`.
    pub tools: Option<String>,
    /// JSON: the newest failed tool calls, newest first.
    pub errors: Option<String>,
}
