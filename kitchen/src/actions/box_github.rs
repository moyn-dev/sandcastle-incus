//! A Box's GitHub token (#296). A Box holds the Kitchen's installation token for its one
//! repository, never a person's. It renews that token at `POST /api/github-token` with a secret
//! the Kitchen made for it at its Launch. The secret is worth nothing at GitHub, the Kitchen keeps
//! only its hash on the Box's record, and it names that record, so it yields a token for that
//! Box's repository and no other, and stops working when the Box is deleted or launched again.

use std::fmt;

use laravel::auth::social::Token;
use laravel::model::update;
use laravel::str;
use sha2::{Digest, Sha256};

use crate::actions::github::{self, Repository};
use crate::actions::github_app::{self, BoxToken, BoxTokenRefused};
use crate::actions::launch::BoxSecrets;
use crate::actions::membership::{self, Standing};
use crate::models::{BoxAccess, BoxRecord, User};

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
    secret: RenewalSecret,
}

/// At a Launch: what the launcher may do on the repository, asked now with their token, and the
/// Box's token at that access. A launcher who can only read gets a token that can only read.
pub async fn for_launch(token: &Token, repository: &Repository) -> laravel::Result<Result<ForBox, BoxTokenRefused>> {
    let access = if github::can_write(token, repository).await? {
        BoxAccess::Write
    } else {
        BoxAccess::Read
    };

    Ok(github_app::box_token(repository, access).await?.map(|token| ForBox {
        token,
        access,
        secret: RenewalSecret::generate(),
    }))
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

    /// Makes this the Box's renewal secret, in place of the last Launch's. Called right before
    /// the Box gets it: a Launch that stops earlier leaves a running Box its working secret.
    pub async fn bind(&self, record: &BoxRecord) -> laravel::Result<()> {
        let boxes = BoxRecord::query().filter(BoxRecord::id.eq(record.id));
        update!(boxes {
            github_renewal_hash: hash(self.secret.as_str()),
            github_access: self.access,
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
    #[error(transparent)]
    Token(BoxTokenRefused),
}

/// A Box renews its token. The secret finds the Box's record, the launcher must still be a
/// member of the organization (the rule a CLI token follows, which cuts off a person who left),
/// and the token is minted for the record's repository at the record's access.
pub async fn renew(secret: &str) -> laravel::Result<Result<BoxToken, RenewalRefused>> {
    let Some(record) = BoxRecord::first_where(BoxRecord::github_renewal_hash.eq(hash(secret))).await? else {
        return Ok(Err(RenewalRefused::Unknown));
    };
    let Some(launcher) = User::find(record.user_id).await? else {
        return Ok(Err(RenewalRefused::Unknown));
    };
    match membership::standing(&launcher).await? {
        Standing::Served => {}
        Standing::Left => return Ok(Err(RenewalRefused::LauncherLeft)),
        Standing::Refused(_) => return Ok(Err(RenewalRefused::LauncherUnconfirmed(launcher.login))),
    }

    let access = record.github_access.unwrap_or(BoxAccess::Read);
    Ok(github_app::box_token(&record.repository()?, access)
        .await?
        .map_err(RenewalRefused::Token))
}
