use laravel::config::Section;

/// How long the Kitchen keeps the archive of a deleted Box: unset or 0 is for good (#436), a
/// number of days is an operator's limit. `sc-adm kitchen deploy --archive-days`.
#[derive(Debug, Clone, Section)]
pub struct Archives {
    #[env("KITCHEN_ARCHIVE_DAYS")]
    pub keep_days: Option<u64>,
}
