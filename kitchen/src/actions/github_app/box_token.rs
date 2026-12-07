//! The token a Box holds (#296): the App's installation token for the Box's one repository, at
//! what its launcher may do there. A Launch knows the launcher's access from the launcher's own
//! token. A renewal has no person's token, so the App asks GitHub itself what the launcher may
//! do on the repository now.

use laravel::http::client;
use laravel::time::{Timestamp, ToSpan};
use serde::Deserialize;

use super::installations::{self, AppUnavailable, InstallationToken, Minted, Reach, accept_url};
use super::manifest::{BoxAccess, box_permissions};
use crate::actions::github::{self, Repository, RepositoryAccess};
use crate::models::{GitHubInstallation, User};

/// What the token that asks about a person's access to a repository may do, and nothing else.
/// GitHub lists the question under "Metadata", read.
const METADATA: &[(&str, &str)] = &[("metadata", "read")];

/// How long GitHub has to answer about the launcher. A Box waits for it.
const ACCESS_SECONDS: i64 = 10;

/// The token a Box holds: the App's, for the Box's one repository, for an hour.
#[derive(Debug, Clone)]
pub struct BoxToken {
    pub token: InstallationToken,
    pub expires_at: Timestamp,
}

/// Why the Kitchen gives a Box no token. There is no other token to give it instead: a Box never
/// gets a person's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoxTokenRefused {
    #[error("{0} A Box gets its GitHub token from the Kitchen's own GitHub App.")]
    Unavailable(AppUnavailable),
    #[error(
        "The Kitchen's GitHub App installation on {account} has not granted {}, which a Box needs. An owner of {account} accepts {} on GitHub at {accept_url}. The Kitchen's GitHub App page (/admin/github-app) lists what is missing.",
        missing.join(", "),
        if missing.len() == 1 { "it" } else { "them" }
    )]
    NotGranted {
        account: String,
        missing: Vec<String>,
        accept_url: String,
    },
}

/// Why a renewal gives a Box no token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenewedRefused {
    Token(BoxTokenRefused),
    /// GitHub says the launcher has no access to the repository now.
    NoAccess,
}

/// The repository a Box's token is for. `id` is GitHub's, from its answer at the Launch
/// (`github::ResolvedRepository`) or from the Box's record since, and it alone decides what the
/// token reaches. `name` is the name the Box was launched under: its owner says which
/// installation mints.
#[derive(Debug, Clone, Copy)]
pub struct BoxRepository<'a> {
    pub id: u64,
    pub name: &'a Repository,
}

/// Mints a Box's token at a Launch: for the repository alone, with [`box_permissions`] at the
/// launcher's access, never cached, so no two Boxes share one. Simulated GitHub hands out a
/// token of the same shape that reaches nothing.
pub async fn box_token(
    repository: BoxRepository<'_>,
    access: BoxAccess,
) -> laravel::Result<Result<BoxToken, BoxTokenRefused>> {
    if github::is_simulated() {
        return Ok(Ok(simulated()));
    }

    Ok(mint(repository, &box_permissions(access))
        .await?
        .map(|minted| BoxToken {
            token: minted.token,
            expires_at: minted.expires_at,
        }))
}

/// Mints a Box's token at a renewal, at what `launcher` may do on the repository now. GitHub is
/// asked with the App's own token for the repository's metadata; nothing a Launch found is
/// used. An answer GitHub does not give is an error, never an access.
pub async fn renewed_box_token(
    repository: BoxRepository<'_>,
    launcher: &User,
) -> laravel::Result<Result<BoxToken, RenewedRefused>> {
    if github::is_simulated() {
        let access = github::simulated_access(&launcher.login, repository.name).await?;
        return Ok(match BoxAccess::of(access) {
            Some(_) => Ok(simulated()),
            None => Err(RenewedRefused::NoAccess),
        });
    }

    let asker = match mint(repository, METADATA).await? {
        Ok(asker) => asker,
        Err(refused) => return Ok(Err(RenewedRefused::Token(refused))),
    };
    // The repository's name of today: the record's is the name at the Launch.
    let Some(now) = asker.repositories.first() else {
        return Err(laravel::Error::msg("GitHub named no repository for the App's token"));
    };
    let Some(access) = BoxAccess::of(launcher_access(&asker.token, &now.full_name, launcher).await?) else {
        return Ok(Err(RenewedRefused::NoAccess));
    };

    Ok(mint(repository, &box_permissions(access))
        .await?
        .map(|minted| BoxToken {
            token: minted.token,
            expires_at: minted.expires_at,
        })
        .map_err(RenewedRefused::Token))
}

fn simulated() -> BoxToken {
    BoxToken {
        token: InstallationToken::simulated(),
        expires_at: Timestamp::from(laravel::now()) + 1.hour(),
    }
}

/// A token of the App's installation on the repository's owner, for the repository with this
/// id alone, that may do `wanted`. A permission the installation has not granted, or a token
/// GitHub narrowed below what was asked, is refused with what to accept. A token GitHub says is
/// for any other repository is an error and reaches nobody.
async fn mint(
    repository: BoxRepository<'_>,
    wanted: &[(&str, &str)],
) -> laravel::Result<Result<Minted, BoxTokenRefused>> {
    let Some(app) = super::stored().await? else {
        return Ok(Err(BoxTokenRefused::Unavailable(AppUnavailable::NoApp)));
    };
    // By the owner, not by the repository's name: the name may be an old one, and GitHub decides
    // by the id whether the installation reaches the repository.
    let on_owner = |installations: Vec<GitHubInstallation>| {
        installations.into_iter().find(|installation| {
            !installation.suspended && installation.account.eq_ignore_ascii_case(repository.name.owner())
        })
    };
    let not_installed = || BoxTokenRefused::Unavailable(AppUnavailable::NotInstalled(repository.name.clone()));
    let not_granted = |installation: &GitHubInstallation, missing: Vec<String>| BoxTokenRefused::NotGranted {
        account: installation.account.clone(),
        missing,
        accept_url: accept_url(installation),
    };

    // The records may be stale when a webhook was lost: GitHub is asked once before a refusal.
    let mut synced = false;
    let mut installation = on_owner(GitHubInstallation::all().await?);
    loop {
        let refused = match installation.take() {
            None => not_installed(),
            Some(found) => {
                let missing = found.permissions.missing(wanted);
                if !missing.is_empty() {
                    not_granted(&found, missing)
                } else if let Some(minted) =
                    installations::mint(&app, found.installation_id, Reach::Id(repository.id), wanted).await?
                {
                    let narrowed = minted.permissions.missing(wanted);
                    if !narrowed.is_empty() {
                        return Ok(Err(not_granted(&found, narrowed)));
                    }
                    if !matches!(minted.repositories.as_slice(), [only] if only.id == repository.id) {
                        return Err(laravel::Error::msg(format!(
                            "GitHub minted a token that is not for {} (id {}) alone. It was handed to nobody.",
                            repository.name, repository.id
                        )));
                    }

                    return Ok(Ok(minted));
                } else {
                    not_installed()
                }
            }
        };
        if synced {
            return Ok(Err(refused));
        }
        synced = true;
        installation = on_owner(installations::sync(&app).await?);
    }
}

/// What GitHub said when asked about a login's access.
enum Asked {
    Access(RepositoryAccess),
    /// GitHub knows no such login, or the login is another account's now.
    NotTheirs,
}

/// What the launcher may do on the repository now, asked with the App's token. GitHub counts
/// every source of access: the repository, teams, the organization's base permission. It is
/// asked by login, and the Kitchen's record of a login goes stale when the person renames their
/// account, so a login that is unknown or another account's is looked up by the account's id
/// before the person counts as without access.
async fn launcher_access(
    token: &InstallationToken,
    full_name: &str,
    launcher: &User,
) -> laravel::Result<RepositoryAccess> {
    if let Asked::Access(access) = asked(token, full_name, &launcher.login, launcher.github_id).await? {
        return Ok(access);
    }
    let renamed = login_of(token, launcher.github_id)
        .await?
        .filter(|current| !current.eq_ignore_ascii_case(&launcher.login));
    let Some(current) = renamed else {
        return Ok(RepositoryAccess::None);
    };

    Ok(match asked(token, full_name, &current, launcher.github_id).await? {
        Asked::Access(access) => access,
        Asked::NotTheirs => RepositoryAccess::None,
    })
}

async fn asked(token: &InstallationToken, full_name: &str, login: &str, github_id: u64) -> laravel::Result<Asked> {
    #[derive(Deserialize)]
    struct Answer {
        permission: String,
        user: Option<Account>,
    }
    #[derive(Deserialize)]
    struct Account {
        id: u64,
    }

    let response = get(token, &format!("/repos/{full_name}/collaborators/{login}/permission")).await?;
    // GitHub answers `200` with `none` for an account without access, and `404` for a login it
    // does not know. Every other refusal, a rate limit among them, says nothing about the person.
    match response.status().as_u16() {
        200..=299 => {}
        404 => return Ok(Asked::NotTheirs),
        status => {
            return Err(laravel::Error::msg(format!(
                "GitHub answered HTTP {status} for a person's access to a repository"
            )));
        }
    }
    let answer: Answer = response.json()?;
    // The answer names the account it is about. One that names none says nothing about the
    // launcher, and is no allow.
    let Some(account) = answer.user else {
        return Err(laravel::Error::msg(
            "GitHub answered a person's access to a repository without naming the account",
        ));
    };
    if account.id != github_id {
        return Ok(Asked::NotTheirs);
    }

    // GitHub reports `maintain` as `write` and `triage` as `read` here.
    Ok(Asked::Access(match answer.permission.as_str() {
        "admin" => RepositoryAccess::Admin,
        "write" => RepositoryAccess::Write,
        "read" => RepositoryAccess::Read,
        "none" => RepositoryAccess::None,
        other => {
            return Err(laravel::Error::msg(format!(
                "GitHub answered the permission {other:?}, which the Kitchen does not know"
            )));
        }
    }))
}

/// The login the account has now. `None` when GitHub knows no such account.
async fn login_of(token: &InstallationToken, github_id: u64) -> laravel::Result<Option<String>> {
    #[derive(Deserialize)]
    struct Account {
        login: String,
    }

    let response = get(token, &format!("/user/{github_id}")).await?;
    match response.status().as_u16() {
        200..=299 => Ok(Some(response.json::<Account>()?.login)),
        404 => Ok(None),
        status => Err(laravel::Error::msg(format!(
            "GitHub answered HTTP {status} for an account"
        ))),
    }
}

async fn get(token: &InstallationToken, path: &str) -> laravel::Result<client::Response> {
    Ok(client::get(format!("{}{path}", github::api_url()))
        .token(token.secret())
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .timeout(ACCESS_SECONDS.seconds())
        .await?)
}
