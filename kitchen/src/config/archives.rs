use laravel::config::Section;

/// How long the Kitchen keeps the archive of a deleted Box. `sc-adm kitchen deploy --archive-days`.
#[derive(Debug, Clone, Section)]
pub struct Archives {
    #[env("KITCHEN_ARCHIVE_DAYS", default = 90)]
    pub keep_days: u64,
}
