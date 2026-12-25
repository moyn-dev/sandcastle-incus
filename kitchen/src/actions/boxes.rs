//! What the Kitchen knows about a Box beyond its record.

use laravel::prelude::*;

use crate::actions::github::{self, GitHubSource, Repository, RepositoryAccess};
use crate::actions::sc::Machine;
use crate::models::{BoxRecord, User};

/// The port T3 serves on, on a Box. kitchen-setup used the same.
pub const T3_PORT: u16 = 3773;

/// The Box's own HTTPS hostname: its derived Machine Public Hostname `<box>.<Project Domain>`,
/// which it has when the Launch Project has a Project Domain. The tenant sidecar sends it to the
/// Box's default port, T3's, and `<port>-<box>.<Project Domain>` to a port the Box opened.
pub fn public_hostname(machine: &Machine) -> Option<&str> {
    machine.public_hostnames.iter().map(String::as_str).find(|hostname| {
        hostname
            .strip_prefix(machine.name.as_str())
            .is_some_and(|domain| domain.starts_with('.'))
    })
}

/// The Box's own HTTPS hostname when it leads to T3: the Box's default port is T3's. A Box created
/// before the Kitchen passed `--port` has a hostname that leads elsewhere.
pub fn t3_hostname(machine: &Machine) -> Option<&str> {
    public_hostname(machine).filter(|_| machine.default_port == Some(T3_PORT))
}

/// Where a browser reaches a Box's T3: [`t3_hostname`], else its private address. Either way the
/// browser must be on the tenant's network.
pub fn t3_origin(machine: &Machine) -> Option<String> {
    match t3_hostname(machine) {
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

/// Who besides its launcher a Box is for, and with it every job of it and what is kept of it.
/// A record says which: `BoxRecord::audience`, `Job::audience`, `Archive::audience`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    /// Everyone GitHub lets read its repository sees it, and whoever can write there reaches it.
    Repository,
    /// Personal jot credentials or sibling repositories give access beyond this repository.
    /// The Box, its log, sessions and archive stay private to the launcher.
    LauncherAlone,
}

impl Audience {
    pub fn alone(launcher_alone: bool) -> Self {
        if launcher_alone {
            Self::LauncherAlone
        } else {
            Self::Repository
        }
    }

    /// Whether anyone but the launcher is let in at all, by what GitHub says of them. A reader
    /// that keeps an earlier yes, or has a rule of its own, asks this first.
    pub fn admits_others(self) -> bool {
        self == Self::Repository
    }
}

/// The one answer to "what may this person do with this Box", for every page, list and socket.
/// The launcher always sees and reaches their own Box, also when they cannot read its repository
/// any more. Anyone else is what GitHub says of them and the repository now: `repository_access`
/// is its live answer and is awaited only for them. Its error is returned as an error, never
/// taken as an allow. What is its launcher's alone does not exist to anyone else, whatever GitHub
/// says of them, and GitHub is not asked.
pub async fn decide(
    user: &User,
    launcher: u64,
    audience: Audience,
    repository_access: impl Future<Output = laravel::Result<RepositoryAccess>>,
) -> laravel::Result<Access> {
    if user.id == launcher {
        return Ok(Access::Launcher);
    }
    if !audience.admits_others() {
        return Ok(Access::None);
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
    audience: Audience,
    repository: Option<&Repository>,
) -> laravel::Result<Access> {
    decide(user, launcher, audience, async {
        // Without a repository, as for a Box for a link, nobody but the launcher is let in.
        let Some(repository) = repository else {
            return Ok(RepositoryAccess::None);
        };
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
    match access(
        source,
        user,
        record.user_id,
        record.audience(),
        record.target()?.repository(),
    )
    .await?
    {
        Access::Launcher => Ok(record),
        Access::Writer | Access::Reader => Err(laravel::abort(403)),
        Access::None => Err(laravel::abort(404)),
    }
}
