use laravel::time::{Timestamp, ToSpan};

use super::box_token::{BoxRepository, BoxTokenRefused, launcher_access, mint};
use super::grantable::GrantPermissions;
use super::installations::{InstallationToken, RepositoryReader};
use crate::actions::github::{self, Repository, RepositoryAccess};
use crate::models::User;

const CONTENTS: &[(&str, &str)] = &[("contents", "read"), ("metadata", "read")];

#[derive(Debug)]
pub struct GrantedToken {
    pub token: InstallationToken,
    pub expires_at: Timestamp,
    pub repository: String,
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

pub async fn launcher_may(
    reader: &RepositoryReader,
    repository: &Repository,
    launcher: &User,
) -> laravel::Result<RepositoryAccess> {
    Ok(launcher_access(reader.token(), &repository.to_string(), launcher)
        .await?
        .0)
}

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

pub fn simulated_grant_token(target: &Repository, permissions: &GrantPermissions) -> GrantedToken {
    GrantedToken {
        token: InstallationToken::simulated(),
        expires_at: Timestamp::from(laravel::now()) + 1.hour(),
        repository: target.to_string(),
        permissions: permissions.to_string(),
    }
}
