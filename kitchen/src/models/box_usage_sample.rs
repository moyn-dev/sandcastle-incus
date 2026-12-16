use laravel::model::model;
use laravel::time::Timestamp;

/// One reading of a running Box's CPU and memory, as `sc stats` gave it. The sampler writes one
/// row per running Box each minute and keeps an hour of them (`actions::box_usage`).
#[model(table = "box_usage_samples")]
pub struct BoxUsageSample {
    pub id: u64,
    pub machine: String,
    pub sampled_at: Timestamp,
    /// CPU time the Box has used since it started, in nanoseconds. It starts again at a restart.
    pub cpu_ns: i64,
    /// CPU time available to the Box per second, in nanoseconds; 0 when Incus did not say.
    pub cpu_allowance_ns: i64,
    pub memory_bytes: i64,
    pub memory_limit_bytes: i64,
}
