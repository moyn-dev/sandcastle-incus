//! A Box's GitHub token (#296). A Box holds the Kitchen's installation token for its one
//! repository, never a person's. It renews that token at `POST /api/github-token` with a secret
//! the Kitchen made for it at its Launch. The secret is worth nothing at GitHub, the Kitchen keeps
//! only its hash on the Box's record, and it names that record, so it yields a token for that
//! Box's repository and no other, and stops working when the Box is deleted or launched again.
//!
//! The Box's record keeps GitHub's id of the repository, not only its name. At every renewal the
//! Kitchen asks GitHub again: is the launcher still a member of the organization, and what may
//! they do on the repository now. Nothing a Launch found about the launcher's access is kept.

use std::fmt;

use laravel::auth::social::Token;
use laravel::model::update;
use laravel::str;
use sha2::{Digest, Sha256};

use crate::actions::github::{self, Repository};
use crate::actions::github_app::{self, AppUnavailable, BoxAccess, BoxToken, BoxTokenRefused, RenewedRefused};
use crate::actions::launch::BoxSecrets;
use crate::actions::membership::{self, Standing};
use crate::models::{BoxRecord, User};

/// How a renewal secret starts, so a page or a summary that shows one redacts it by its shape.
pub const SECRET_PREFIX: &str = "kitchen_box_";

/// The secret a Box renews its GitHub token with. Shown once, to the Box.
pub struct RenewalSecret(String);

impl RenewalSecret {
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

fn hash(secret: &str) -> String {
    Sha256::digest(secret)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
    secret: RenewalSecret,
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
            secret: RenewalSecret::generate(),
        })
        .map_err(LaunchRefused::Token))
}

impl ForBox {
    /// The lines `box.sh secrets` reads: the token, the renewal secret and where to renew, and
    /// the launcher's name and address for git, which an installation token cannot ask GitHub
    /// for. Commits on the Box stay the launcher's; pushes are the App's.
    pub fn hand_over(&self, launcher: &User, secrets: &mut BoxSecrets) {
        secrets.set("GH_TOKEN", self.token.token.secret());
        secrets.set("GH_RENEWAL_SECRET", self.secret.as_str());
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

    /// Before the secrets go to the Box: the new secret renews beside the one the Box holds.
    /// The Kitchen cannot know which of the two is on the Box until the Box has written the new
    /// one, and a Launch that fails here must leave a running Box its working secret.
    ///
    /// A secret is for one repository id. When GitHub knows the repository by another id than
    /// at the last Launch, it was created again under its name, and the old secret ends here.
    pub async fn offer(&self, record: &BoxRecord) -> laravel::Result<()> {
        let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
        if record.github_repository_id == Some(self.repository_id) {
            update!(boxes {
                github_renewal_next_hash: hash(self.secret.as_str()),
            })
            .await?;
        } else {
            update!(boxes {
                github_renewal_hash: None::<String>,
                github_renewal_next_hash: hash(self.secret.as_str()),
                github_repository_id: self.repository_id,
            })
            .await?;
        }

        Ok(())
    }

    /// Once the Box has written the secrets: the new one is its only secret, and the last
    /// Launch's renews nothing any more.
    pub async fn settle(&self, record: &BoxRecord) -> laravel::Result<()> {
        let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
        update!(boxes {
            github_renewal_hash: hash(self.secret.as_str()),
            github_renewal_next_hash: None::<String>,
        })
        .await?;

        Ok(())
    }
}

/// Why a renewal gives no token.
#[derive(Debug, thiserror::Error)]
pub enum RenewalRefused {
    /// No Box has this secret: it is wrong, or its Box was deleted or launched again since.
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
        "{repository} is no longer the repository this Box was launched for, or the Kitchen's GitHub App no longer reaches it: GitHub gives the App no token for the repository with the id {id}. A repository that was deleted and created again under its name, or moved out of its organization, is another repository to GitHub. Launch the Box again."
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

/// A Box renews its token. The secret finds the Box's record. The launcher must still be a
/// member of the organization (the rule a CLI token follows, which cuts off a person who left),
/// and GitHub is asked what the launcher may do on the repository now: write or more mints the
/// write set, read the read-only set, nothing refuses. The token is for the repository GitHub
/// knows by the record's id. Every renewal is logged, without the secret and without the token,
/// so that the use of a copied secret shows.
pub async fn renew(secret: &str) -> laravel::Result<Result<BoxToken, RenewalRefused>> {
    let hash = hash(secret);
    let record = match BoxRecord::first_where(BoxRecord::github_renewal_hash.eq(&hash)).await? {
        Some(record) => Some(record),
        None => BoxRecord::first_where(BoxRecord::github_renewal_next_hash.eq(&hash)).await?,
    };
    let Some(record) = record else {
        tracing::info!(
            outcome = RenewalRefused::Unknown.outcome(),
            "a Box's GitHub token renewal was refused"
        );
        return Ok(Err(RenewalRefused::Unknown));
    };

    let renewed = renew_for(&record).await?;
    let repository = format!("{}/{}", record.owner, record.repo);
    match &renewed {
        Ok(_) => {
            tracing::info!(r#box = %record.machine, %repository, outcome = "renewed", "a Box renewed its GitHub token")
        }
        Err(refused) => tracing::info!(
            r#box = %record.machine,
            %repository,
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
