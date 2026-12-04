//! What the Kitchen knows about a Box beyond its record.

use laravel::prelude::*;

use crate::actions::github::{self, Repository};
use crate::actions::sc::Machine;
use crate::models::User;

/// The port T3 serves on, on a Box. kitchen-setup used the same.
pub const T3_PORT: u16 = 3773;

/// Where a browser reaches a Box's T3. Today that is the Box's private address, so the browser
/// must be on the tenant's network. A Box's own HTTPS hostname replaces it here.
pub fn t3_origin(machine: &Machine) -> Option<String> {
    machine.private_ip.as_ref().map(|ip| format!("http://{ip}:{T3_PORT}"))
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

/// The launcher is known without GitHub. Anyone else is asked about live, with their token, so a
/// missing token is `GitHubTokenNeeded`.
pub async fn access(session: &Session, user: &User, launcher: u64, repository: &Repository) -> laravel::Result<Access> {
    if user.id == launcher {
        return Ok(Access::Launcher);
    }
    let token = github::token(session, user)?;

    Ok(if github::can_read(&token, repository).await? {
        Access::Reader
    } else {
        Access::None
    })
}
