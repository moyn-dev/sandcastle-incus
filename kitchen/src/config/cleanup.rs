use laravel::config::Section;

/// Cleanup's mode and waits as the deploy set them. `sc-adm kitchen deploy --cleanup*`. Days and
/// hours may be fractions. The mode a Kitchen admin sets in the page wins over `mode`.
#[derive(Debug, Clone, Section)]
pub struct Cleanup {
    /// `off`, `report` or `act`.
    #[env("KITCHEN_CLEANUP", default = "off")]
    pub mode: String,

    /// A running Box nobody used for this long is stopped.
    #[env("KITCHEN_CLEANUP_IDLE_DAYS", default = "3")]
    pub idle_days: String,

    /// A stopped Box whose work is all pushed is deleted after this long.
    #[env("KITCHEN_CLEANUP_STOPPED_DAYS", default = "30")]
    pub stopped_days: String,

    /// The same, when its issue or pull request is closed or merged.
    #[env("KITCHEN_CLEANUP_CLOSED_DAYS", default = "7")]
    pub closed_days: String,

    /// How long after a run the scheduler starts the next.
    #[env("KITCHEN_CLEANUP_EVERY_HOURS", default = "24")]
    pub every_hours: String,
}
