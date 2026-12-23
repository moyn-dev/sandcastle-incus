use laravel::model::model;
use laravel::time::Timestamp;

/// A warning a person dismissed (#551): one occurrence, named by its key
/// (`actions::warnings::Warning::key`). It goes with its Box's record, and `warnings::sweep`
/// removes it once the warning's condition has cleared.
#[model(table = "warning_dismissals")]
pub struct WarningDismissal {
    pub id: u64,
    pub user_id: u64,
    /// The `BoxRecord` the warning was listed under.
    pub box_id: u64,
    pub key: String,
    pub dismissed_at: Timestamp,
}
