//! What the Kitchen knows about a Box beyond its record.

use laravel::prelude::*;

use crate::actions::github::{self, Repository};
use crate::actions::sc::Machine;
use crate::models::User;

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

/// What a person may do with a Box, or with what is kept of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The launcher: they see it, and they stop and delete it.
    Launcher,
    /// Someone who can read the repository on GitHub: they see it.
    Reader,
    /// Anyone else. To them it does not exist.
    None,
}

impl Access {
    pub fn can_see(self) -> bool {
        self != Self::None
    }
}

/// The one answer to "may this person see this Box", for every page, list and socket. The
/// launcher always sees and reaches their own Box, also when they cannot read its repository any
/// more. Anyone else needs read access now: `can_read` is GitHub's live answer and is awaited
/// only for them. Its error is returned as an error, never taken as an allow.
pub async fn decide(
    user: &User,
    launcher: u64,
    can_read: impl Future<Output = laravel::Result<bool>>,
) -> laravel::Result<Access> {
    if user.id == launcher {
        return Ok(Access::Launcher);
    }

    Ok(if can_read.await? { Access::Reader } else { Access::None })
}

/// [`decide`] with the token from the person's session, which only someone who is not the
/// launcher needs: for them a missing token is `GitHubTokenNeeded`.
pub async fn access(session: &Session, user: &User, launcher: u64, repository: &Repository) -> laravel::Result<Access> {
    decide(user, launcher, async {
        let token = github::token(session, user)?;
        github::can_read(&token, repository).await
    })
    .await
}
