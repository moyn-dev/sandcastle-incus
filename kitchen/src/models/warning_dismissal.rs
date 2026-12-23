use laravel::model::model;
use laravel::time::Timestamp;

/// A warning a person dismissed (#551): one occurrence, named by its key
/// (`actions::warnings::Warning::key`). A thread's goes with its Box's record, and
/// `warnings::sweep` removes it once the warning's condition has cleared.
#[model(table = "warning_dismissals")]
pub struct WarningDismissal {
    pub id: u64,
    pub user_id: u64,
    /// The `BoxRecord` a thread's warning was listed under; `None` for a pull request's, which
    /// several Boxes can list.
    pub box_id: Option<u64>,
    pub key: String,
    pub dismissed_at: Timestamp,
}
