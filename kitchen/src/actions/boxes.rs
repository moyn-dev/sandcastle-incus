//! What the Kitchen knows about a Box beyond its record.

use laravel::prelude::*;

use crate::actions::github::{self, GitHubSource, Repository, RepositoryAccess};
use crate::actions::sc::Machine;
use crate::models::{BoxRecord, User};

/// The port T3 serves on, on a Box. kitchen-setup used the same.
pub const T3_PORT: u16 = 3773;

/// The Box's own HTTPS hostname: its derived Machine Public Hostname `<box>.<Project Domain>`,
/// which it has when the Launch Project has a Project Domain. A wildcard name is for the Box's
/// ports, not for T3.
pub fn public_hostname(machine: &Machine) -> Option<&str> {
    machine.public_hostnames.iter().map(String::as_str).find(|hostname| {
        hostname
            .strip_prefix(machine.name.as_str())
            .is_some_and(|domain| domain.starts_with('.'))
    })
}

/// The line `box.sh` prints when its router answers (`images/box/README.md`, "The Box's HTTPS
/// names"). Without it nothing serves the Box's hostname.
pub const ROUTER_READY: &str = "Router: T3 at the Box's HTTPS names";

/// Where a browser reaches a Box's T3: its HTTPS hostname when the Box's router answers, else its
/// private address. Either way the browser must be on the tenant's network.
pub fn t3_origin(machine: &Machine, router_ready: bool) -> Option<String> {
    match public_hostname(machine).filter(|_| router_ready) {
        Some(hostname) => Some(format!("https://{hostname}")),
        None => machine.private_ip.as_ref().map(|ip| format!("http://{ip}:{T3_PORT}")),
    }
}

/// What a person may do with a Box, or with what is kept of it. There are two questions, and
/// each handler asks the one it means: [`Self::can_see`] and [`Self::can_reach`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The launcher: they see it and reach it, and they stop and delete it.
    Launcher,
    /// Someone who can write to the repository on GitHub: they see it and reach it.
    Writer,
    /// Someone who can only read the repository on GitHub: they see it.
    Reader,
    /// Anyone else. To them it does not exist.
    None,
}

impl Access {
    /// Seeing a Box: the Box list, its jobs and launch log, its sessions and its archive pages,
    /// the last two without the secrets (`actions::redact`).
    pub fn can_see(self) -> bool {
        self != Self::None
    }

    /// Reaching a Box: a shell on it, through the terminal or a new pairing link, and the
    /// download of its archive, which is not redacted. A shell reads the Box's GitHub token, which may
    /// write to the repository, and the repository secrets on the Box, so reading the repository is not enough (#296).
    pub fn can_reach(self) -> bool {
        matches!(self, Self::Launcher | Self::Writer)
    }
}

/// The one answer to "what may this person do with this Box", for every page, list and socket.
/// The launcher always sees and reaches their own Box, also when they cannot read its repository
/// any more. Anyone else is what GitHub says of them and the repository now: `repository_access`
/// is its live answer and is awaited only for them. Its error is returned as an error, never
/// taken as an allow.
pub async fn decide(
    user: &User,
    launcher: u64,
    repository_access: impl Future<Output = laravel::Result<RepositoryAccess>>,
) -> laravel::Result<Access> {
    if user.id == launcher {
        return Ok(Access::Launcher);
    }

    Ok(match repository_access.await? {
        RepositoryAccess::Admin | RepositoryAccess::Write => Access::Writer,
        RepositoryAccess::Read => Access::Reader,
        RepositoryAccess::None => Access::None,
    })
}

/// [`decide`] with the person's token from `source`, which only someone who is not the launcher
/// needs: for them a missing token is `GitHubTokenNeeded`.
pub async fn access(
    source: GitHubSource<'_>,
    user: &User,
    launcher: u64,
    repository: &Repository,
) -> laravel::Result<Access> {
    decide(user, launcher, async {
        let token = source.token(user).await?;
        github::repository_access(&token, repository).await
    })
    .await
}

/// The Box's record, for its launcher, who alone stops and deletes it. Someone else who sees the
/// Box is refused (`403`); to anyone else there is no Box (`404`).
pub async fn launchers_box(source: GitHubSource<'_>, user: &User, machine: &str) -> laravel::Result<BoxRecord> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .or_abort(404)?;
    match access(source, user, record.user_id, &record.target()?.repository).await? {
        Access::Launcher => Ok(record),
        Access::Writer | Access::Reader => Err(laravel::abort(403)),
        Access::None => Err(laravel::abort(404)),
    }
}
