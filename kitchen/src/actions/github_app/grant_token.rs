//! The App's side of a Box's ask for a grant (#435): the default branch's `kitchen-setup.toml`
//! of the Box's repository, what the launcher may do on the asked repository, and the token for
//! that one repository. `box_github::grants` decides; this asks GitHub.

use laravel::time::{Timestamp, ToSpan};

use super::box_token::{BoxRepository, BoxTokenRefused, launcher_access, mint};
use super::grantable::GrantPermissions;
use super::installations::{InstallationToken, RepositoryReader};
use crate::actions::github::{self, Repository, RepositoryAccess};
use crate::models::User;

/// What reading a file needs of the repository, and nothing else.
const CONTENTS: &[(&str, &str)] = &[("contents", "read"), ("metadata", "read")];

/// A token for one repository, at what a grant gave.
#[derive(Debug)]
pub struct GrantedToken {
    pub token: InstallationToken,
    pub expires_at: Timestamp,
    /// The repository as GitHub names it now.
    pub repository: String,
    /// What GitHub says the token may do, `metadata` left out: `contents:write workflows:write`.
    pub permissions: String,
}

/// The `kitchen-setup.toml` of the Box's repository's default branch, read with a token of the
/// App for that repository alone, by its id, so a renamed repository is read under its name of
/// today. `None` when the file is not there.
pub async fn default_branch_setup(own: BoxRepository<'_>) -> laravel::Result<Result<Option<String>, BoxTokenRefused>> {
    let reading = match mint(own, &[own.id], CONTENTS, &[]).await? {
        Ok(reading) => reading,
        Err(refused) => return Ok(Err(refused)),
    };
    let Some(now) = reading.repositories.first() else {
        return Err(laravel::Error::msg("GitHub named no repository for the App's token"));
    };
    let named: Repository = now.full_name.parse()?;

    Ok(Ok(github::file_for_app(
        reading.token.secret(),
        &named,
        "kitchen-setup.toml",
    )
    .await?))
}

/// What `launcher` may do on `repository` now, asked with the App's token for the metadata of its
/// owner's repositories, by the rule a renewal follows.
pub async fn launcher_may(
    reader: &RepositoryReader,
    repository: &Repository,
    launcher: &User,
) -> laravel::Result<RepositoryAccess> {
    Ok(launcher_access(reader.token(), &repository.to_string(), launcher)
        .await?
        .0)
}

/// The token for `target` alone, by its id, that may do `permissions` (what they imply included)
/// and read metadata. Every one of them is required: a permission the installation has not
/// granted, or one GitHub narrowed, is refused with what to accept.
pub async fn grant_token(
    target: BoxRepository<'_>,
    permissions: &GrantPermissions,
) -> laravel::Result<Result<GrantedToken, BoxTokenRefused>> {
    let minted = match mint(target, &[target.id], &permissions.for_mint(), &[]).await? {
        Ok(minted) => minted,
        Err(refused) => return Ok(Err(refused)),
    };
    let Some(now) = minted.repositories.first() else {
        return Err(laravel::Error::msg("GitHub named no repository for the App's token"));
    };
    let words: Vec<String> = minted
        .permissions
        .0
        .iter()
        .filter(|(name, _)| name.as_str() != "metadata")
        .map(|(name, level)| format!("{name}:{level}"))
        .collect();

    Ok(Ok(GrantedToken {
        repository: now.full_name.clone(),
        token: minted.token,
        expires_at: minted.expires_at,
        permissions: words.join(" "),
    }))
}

/// Simulated GitHub's token for a grant, which reaches nothing.
pub fn simulated_grant_token(target: &Repository, permissions: &GrantPermissions) -> GrantedToken {
    GrantedToken {
        token: InstallationToken::simulated(),
        expires_at: Timestamp::from(laravel::now()) + 1.hour(),
        repository: target.to_string(),
        permissions: permissions.to_string(),
    }
}
