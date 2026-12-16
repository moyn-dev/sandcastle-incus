use laravel::model::model;
use laravel::time::Timestamp;

/// One reading of a running Box, as `sc stats` gave it. The sampler writes one row per running
/// Box each minute; the retention keeps a day of them and 15-minute buckets for 30 days
/// (`actions::box_usage`). Rows are keyed by the Box's record, not its machine name.
#[model(table = "box_usage_samples")]
pub struct BoxUsageSample {
    pub id: u64,
    pub machine: String,
    /// The Box record the sample is for. `None` for a row from before samples were keyed.
    pub box_id: Option<u64>,
    pub sampled_at: Timestamp,
    /// The span the row stands for: 1, or 15 once compacted. A compacted row holds the bucket's
    /// last counters, the memory's minimum, maximum and weighted average, and the peak's maximum.
    #[default]
    pub minutes: i64,
    /// CPU time the Box has used since it started, in nanoseconds. It starts again at a restart.
    pub cpu_ns: i64,
    /// CPU time available to the Box per second, in nanoseconds; 0 when Incus did not say.
    pub cpu_allowance_ns: i64,
    pub memory_bytes: i64,
    pub memory_limit_bytes: i64,
    pub memory_min_bytes: Option<i64>,
    pub memory_max_bytes: Option<i64>,
    pub memory_peak_bytes: Option<i64>,
    pub processes: Option<i64>,
    /// Counters since the Box started, as `cpu_ns` is.
    pub disk_read_bytes: Option<i64>,
    pub disk_write_bytes: Option<i64>,
    pub net_rx_bytes: Option<i64>,
    pub net_tx_bytes: Option<i64>,
}
