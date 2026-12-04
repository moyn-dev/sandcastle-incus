use laravel::config::Section;

/// Links that add a Box to herdr. Off unless the operator turns them on.
#[derive(Debug, Clone, Section)]
pub struct Herdr {
    /// Shows a `herdr-add://` link on each running Box, and serves the `herdr-add` handler that
    /// opens such links at `/herdr-add`.
    #[env("KITCHEN_HERDR_LINKS", default = false)]
    pub links: bool,
}
