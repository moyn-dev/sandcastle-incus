use laravel::config::Section;

/// The `pull-refresh` tick, which asks GitHub for the pull request status of running Boxes with
/// each launcher's own token while no page is open (#554).
#[derive(Debug, Clone, Section)]
pub struct PullRefresh {
    /// On unless turned off. Off, nothing in the background asks GitHub for pull requests: the
    /// statuses are as fresh as the last card's ask. Read at each pass, so a restart turns it off
    /// without a deploy. Tests turn it off and a test of the tick turns it on.
    #[env("KITCHEN_PULL_REFRESH", default = true)]
    pub on: bool,
}
