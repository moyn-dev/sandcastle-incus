//! A Box's GitHub token (#296). A Box holds the Kitchen's installation token for its one
//! repository, never a person's. It renews that token at `POST /api/github-token` with a secret
//! the Kitchen made for it at its Launch. The secret is worth nothing at GitHub. The Kitchen keeps
//! its hash on the Box's record, and the secret itself, encrypted, only while the Box has not
//! proved that it holds it. The secret names that record, so it yields a token for that Box's
//! repository and no other.
//!
//! What ends a secret, and nothing else does: the Box proving that it holds the next one (a
//! Launch whose log reached phase 4, or the Box's first renewal with the new secret), the Box's
//! deletion, and a Launch that finds the repository under another id at GitHub. [`handover`]
//! has the states. So a successful Launch ends the secret before it at once, with one exception:
//! when the Launch before it stopped after it had sent a secret and before the Box proved it,
//! the Box may hold that secret already, so the Launch sends the same one again and it stays the
//! Box's. The Launch after that makes a new one.
//!
//! The Box's record keeps GitHub's id of the repository, not only its name. At every renewal the
//! Kitchen asks GitHub again: is the launcher still a member of the organization, and what may
//! they do on the repository now. Nothing a Launch found about the launcher's access is kept.

use std::fmt;
use std::net::IpAddr;

use laravel::auth::social::Token;
use laravel::model::update;
use laravel::{crypt, str};

use crate::actions::github::{self, Repository};
use crate::actions::github_app::{self, AppUnavailable, BoxAccess, BoxToken, BoxTokenRefused, RenewedRefused};
use crate::actions::launch::BoxSecrets;
use crate::actions::membership::{self, Standing};
use crate::models::{BoxRecord, User};

pub mod handover;

use self::handover::{Handover, Matched, SecretHash, Sends};

/// How a renewal secret starts, so a page or a summary that shows one redacts it by its shape.
pub const SECRET_PREFIX: &str = "kitchen_box_";

/// The secret a Box renews its GitHub token with. Shown once, to the Box.
pub struct RenewalSecret(String);

impl RenewalSecret {
    pub fn hash(&self) -> SecretHash {
        SecretHash::of(&self.0)
    }

    fn generate() -> Self {
        Self(format!("{SECRET_PREFIX}{}", str::random(40)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RenewalSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RenewalSecret([redacted])")
    }
}

/// Where a Box renews its GitHub token: the Kitchen's own address, from `APP_URL`.
pub fn renewal_url() -> String {
    format!("{}/api/github-token", laravel::config().app.url.trim_end_matches('/'))
}

/// What a Launch hands a Box for GitHub.
#[derive(Debug)]
pub struct ForBox {
    pub token: BoxToken,
    pub access: BoxAccess,
    repository_id: u64,
}

/// Why a Launch gets no token for its Box.
#[derive(Debug, thiserror::Error)]
pub enum LaunchRefused {
    #[error("{login} cannot read {repository} on GitHub now, so the Kitchen launches no Box for it.")]
    CannotRead { login: String, repository: Repository },
    #[error(transparent)]
    Token(#[from] BoxTokenRefused),
}

/// At a Launch: what the launcher may do on the repository, asked now with their token, and the
/// Box's token at that access. A launcher who can only read gets a token that can only read.
pub async fn for_launch(
    launcher: &User,
    token: &Token,
    repository: &Repository,
) -> laravel::Result<Result<ForBox, LaunchRefused>> {
    let found = github::resolve(token, repository).await?;
    let Some((resolved, access)) = found.and_then(|(resolved, access)| Some((resolved, BoxAccess::of(access)?))) else {
        return Ok(Err(LaunchRefused::CannotRead {
            login: launcher.login.clone(),
            repository: repository.clone(),
        }));
    };

    Ok(github_app::box_token(&resolved, access)
        .await?
        .map(|token| ForBox {
            token,
            access,
            repository_id: resolved.id,
        })
        .map_err(LaunchRefused::Token))
}

impl ForBox {
    /// The lines `box.sh secrets` reads, but for the renewal secret, which [`ForBox::offer`]
    /// gives: the token, where to renew, and the launcher's name and address for git, which an
    /// installation token cannot ask GitHub for. Commits on the Box stay the launcher's; pushes
    /// are the App's.
    pub fn hand_over(&self, launcher: &User, secrets: &mut BoxSecrets) {
        secrets.set("GH_TOKEN", self.token.token.secret());
        secrets.tell("GH_RENEWAL_URL", renewal_url());
        secrets.tell("GH_TOKEN_EXPIRES_AT", self.token.expires_at.as_second().to_string());
        let name = launcher
            .name
            .as_deref()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(&launcher.login);
        secrets.tell("GH_GIT_NAME", name);
        secrets.tell(
            "GH_GIT_EMAIL",
            format!(
                "{}+{}@users.noreply.{}",
                launcher.github_id,
                launcher.login,
                github::enterprise_host().unwrap_or_else(|| "github.com".to_owned())
            ),
        );
    }

    /// Before the secrets go to the Box: the secret this Launch sends, which renews from now on
    /// beside the one the Box holds. A Launch that fails after this leaves a running Box its
    /// working secret.
    ///
    /// When a Launch before this one offered a secret that the Box has not proved yet, the Box
    /// may hold it already, so this Launch sends that one again and makes no third. The Kitchen
    /// keeps a pending secret encrypted for that, until it is proved.
    ///
    /// A secret is for one repository id. When GitHub knows the repository by another id than
    /// at the last Launch, it was created again under its name, and the old secrets end here.
    pub async fn offer(&self, record: &BoxRecord) -> laravel::Result<RenewalSecret> {
        let new = RenewalSecret::generate();
        // A renewal may prove the pending secret while this runs, so the record is read now and
        // written only if its pending secret is still the one read.
        for _ in 0..3 {
            let record = BoxRecord::find_or_fail(record.id).await?;
            let repository = if record.github_repository_id == Some(self.repository_id) {
                handover::Repository::Same
            } else {
                handover::Repository::Other
            };
            let (state, sends) = Handover::of(
                record.github_renewal_hash.as_deref(),
                record.github_renewal_next_hash.as_deref(),
            )
            .offered(new.hash(), repository);
            if sends == Sends::Pending {
                match record.github_renewal_next.as_deref().map(crypt::decrypt_string) {
                    Some(Ok(pending)) => return Ok(RenewalSecret(pending)),
                    // The pending secret cannot be read, as after a change of `APP_KEY`. A Box
                    // that holds it loses it here and gets the new one when this Launch writes it.
                    _ => tracing::warn!(
                        r#box = %record.machine,
                        "a Box's pending renewal secret could not be read and is replaced"
                    ),
                }
            }

            let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
            let boxes = match &record.github_renewal_next_hash {
                Some(pending) => boxes.filter(BoxRecord::github_renewal_next_hash.eq(pending)),
                None => boxes.filter(BoxRecord::github_renewal_next_hash.is_null()),
            };
            let written = update!(boxes {
                github_renewal_hash: state.current().map(|hash| hash.as_str().to_owned()),
                github_renewal_next_hash: new.hash().as_str().to_owned(),
                github_renewal_next: crypt::encrypt_string(new.as_str())?,
                github_repository_id: self.repository_id,
            })
            .await?;
            if written == 1 {
                return Ok(new);
            }
        }

        Err(laravel::Error::msg(format!(
            "the renewal secrets of the Box {} kept changing while a Launch offered a new one",
            record.machine
        )))
    }
}

/// The Box proved that it holds the secret with this hash: the launch log reached phase 4, or a
/// renewal arrived with it. When it is the pending one, it becomes the Box's only secret and the
/// one before it renews nothing any more. Otherwise nothing changes, so a proof that arrives
/// twice, or late, is harmless.
pub async fn proved(record: &BoxRecord, hash: &SecretHash) -> laravel::Result<()> {
    let boxes = BoxRecord::query()
        .filter(BoxRecord::id.eq(record.id))
        .filter(BoxRecord::github_renewal_next_hash.eq(hash.as_str()));
    update!(boxes {
        github_renewal_hash: hash.as_str(),
        github_renewal_next_hash: None::<String>,
        github_renewal_next: None::<String>,
    })
    .await?;

    Ok(())
}

/// Why a renewal gives no token.
#[derive(Debug, thiserror::Error)]
pub enum RenewalRefused {
    /// No Box has this secret: it is wrong, its Box was deleted, or the Box proved a newer one.
    #[error("The Kitchen knows no Box with this renewal secret. Launch the Box again to get a new one.")]
    Unknown,
    #[error("The Box's launcher is no longer a member of the organization, so the Box gets no GitHub token.")]
    LauncherLeft,
    #[error(
        "The Kitchen could not confirm for {hours} hours that {login} is still a member of the organization, so the Box gets no GitHub token now. When {login} signs in to the Kitchen, the Box renews again.",
        hours = membership::CEILING_HOURS,
        login = .0
    )]
    LauncherUnconfirmed(String),
    #[error(
        "{login} can no longer read {repository} on GitHub, so the Box they launched gets no GitHub token. When {login} has access again, the Box renews again."
    )]
    LauncherLostAccess { login: String, repository: Repository },
    #[error(
        "{repository} is no longer the repository this Box was launched for, or the Kitchen's GitHub App no longer reaches it, or its organization was renamed: the Kitchen finds no installation of its App on {owner} that gives a token for the repository with the id {id}. A repository that was deleted and created again under its name, or moved out of its organization, is another repository to GitHub. The Kitchen finds the App's installation by the organization's name, so after a rename of the organization a Box launched before it renews nothing. Launch the Box again.",
        owner = repository.owner()
    )]
    RepositoryGone { repository: Repository, id: u64 },
    /// GitHub did not answer, or answered something the Kitchen cannot read. That is never a
    /// yes: the Box asks again.
    #[error(
        "The Kitchen could not ask GitHub what {login} may do on {repository} now, or got no token from it, so the Box gets no GitHub token yet. The Box asks again."
    )]
    GitHubFailed { login: String, repository: Repository },
    #[error(transparent)]
    Token(BoxTokenRefused),
}

impl RenewalRefused {
    /// Whether asking again soon may give a token: GitHub failed, or an owner has yet to accept
    /// a permission. Every other refusal stands until a person changes something.
    pub fn is_for_now(&self) -> bool {
        matches!(self, Self::GitHubFailed { .. } | Self::Token(_))
    }

    /// One word for the log.
    fn outcome(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown secret",
            Self::LauncherLeft => "launcher left the organization",
            Self::LauncherUnconfirmed(_) => "membership not confirmed",
            Self::LauncherLostAccess { .. } => "launcher has no access",
            Self::RepositoryGone { .. } => "repository gone",
            Self::GitHubFailed { .. } => "GitHub failed",
            Self::Token(_) => "App cannot mint",
        }
    }
}

/// A Box renews its token. The secret finds the Box's record, and a renewal with the pending
/// secret proves that the Box holds it, whatever else the renewal comes to. The launcher must
/// still be a member of the organization (the rule a CLI token follows, which cuts off a person
/// who left), and GitHub is asked what the launcher may do on the repository now: write or more
/// mints the write set, read the read-only set, nothing refuses. The token is for the repository
/// GitHub knows by the record's id.
///
/// Every renewal is logged with its Box, the caller's address as the Kitchen sees it, and
/// whether the secret was the Box's current or its next one. Never the secret, its hash or the
/// token.
pub async fn renew(secret: &str, client: IpAddr) -> laravel::Result<Result<BoxToken, RenewalRefused>> {
    let hash = SecretHash::of(secret);
    let record = match BoxRecord::first_where(BoxRecord::github_renewal_hash.eq(hash.as_str())).await? {
        Some(record) => Some(record),
        None => BoxRecord::first_where(BoxRecord::github_renewal_next_hash.eq(hash.as_str())).await?,
    };
    let matched = record.as_ref().and_then(|record| {
        Handover::of(
            record.github_renewal_hash.as_deref(),
            record.github_renewal_next_hash.as_deref(),
        )
        .accepts(&hash)
    });
    let (Some(record), Some(matched)) = (record, matched) else {
        tracing::info!(
            %client,
            secret = "unknown",
            outcome = RenewalRefused::Unknown.outcome(),
            "a Box's GitHub token renewal was refused"
        );
        return Ok(Err(RenewalRefused::Unknown));
    };
    if matched == Matched::Next {
        proved(&record, &hash).await?;
    }

    let renewed = renew_for(&record).await?;
    let repository = format!("{}/{}", record.owner, record.repo);
    match &renewed {
        Ok(_) => tracing::info!(
            r#box = %record.machine,
            %repository,
            %client,
            secret = matched.word(),
            outcome = "renewed",
            "a Box renewed its GitHub token"
        ),
        Err(refused) => tracing::info!(
            r#box = %record.machine,
            %repository,
            %client,
            secret = matched.word(),
            outcome = refused.outcome(),
            "a Box's GitHub token renewal was refused"
        ),
    }

    Ok(renewed)
}

async fn renew_for(record: &BoxRecord) -> laravel::Result<Result<BoxToken, RenewalRefused>> {
    let (Some(launcher), Some(id)) = (User::find(record.user_id).await?, record.github_repository_id) else {
        return Ok(Err(RenewalRefused::Unknown));
    };
    match membership::standing(&launcher).await? {
        Standing::Served => {}
        Standing::Left => return Ok(Err(RenewalRefused::LauncherLeft)),
        Standing::Refused(_) => return Ok(Err(RenewalRefused::LauncherUnconfirmed(launcher.login))),
    }

    let repository = github::ResolvedRepository {
        id,
        name: record.repository()?,
    };
    let refused = match github_app::renewed_box_token(&repository, &launcher).await {
        Ok(Ok(token)) => return Ok(Ok(token)),
        Ok(Err(RenewedRefused::NoAccess)) => RenewalRefused::LauncherLostAccess {
            login: launcher.login,
            repository: repository.name,
        },
        Ok(Err(RenewedRefused::Token(BoxTokenRefused::Unavailable(AppUnavailable::NotInstalled(_))))) => {
            RenewalRefused::RepositoryGone {
                repository: repository.name,
                id,
            }
        }
        Ok(Err(RenewedRefused::Token(refused))) => RenewalRefused::Token(refused),
        // An error is GitHub's, or the Kitchen's while asking it. It is never an allow, and
        // never a reason to mint from what an earlier answer said.
        Err(error) => {
            tracing::warn!(r#box = %record.machine, %error, "GitHub could not be asked for a Box's renewal");
            RenewalRefused::GitHubFailed {
                login: launcher.login,
                repository: repository.name,
            }
        }
    };

    Ok(Err(refused))
}
