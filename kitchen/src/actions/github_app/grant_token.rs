//! GitHub as a Box's ask for a grant finds it (#435): through the Kitchen's own App, or
//! simulated GitHub. `box_github::grants` decides; this module only asks.

use std::collections::HashMap;

use laravel::time::{Timestamp, ToSpan};

use super::box_token::{BoxRepository, BoxTokenRefused, launcher_access, mint};
use super::grantable::GrantPermissions;
use super::installations::{InstallationToken, Minted, Named, RepositoryReader, repository_reader};
use crate::actions::github::{self, GitRef, Repository, RepositoryAccess, ResolvedRepository, SimulatedPerson};
use crate::models::User;

const CONTENTS: &[(&str, &str)] = &[("contents", "read"), ("metadata", "read")];

#[derive(Debug)]
pub struct GrantedToken {
    pub token: InstallationToken,
    pub expires_at: Timestamp,
    /// The repository as GitHub names it now.
    pub repository: Repository,
    /// What GitHub says the token may do, `metadata: read` left out.
    pub permissions: GrantPermissions,
}

/// The default branch of a Box's repository, as an approval reads it.
#[derive(Debug)]
pub enum DefaultBranchSetup {
    /// Its `kitchen-setup.toml`, `None` when there is none.
    Reviewed(Option<String>),
    /// A push reaches the branch without a reviewed pull request, so the Box could approve
    /// itself: nothing on it approves.
    Unreviewed { branch: String },
}

/// What a Box's grant asks GitHub, as one launcher's Box asks it. The App's readers are kept per
/// owner for the one ask, so the names of a `kitchen-setup.toml` cost one token per owner.
pub struct GrantSource {
    simulated: Option<SimulatedPerson>,
    readers: HashMap<String, Option<RepositoryReader>>,
}

impl GrantSource {
    pub async fn new(launcher: &User) -> laravel::Result<Self> {
        let simulated = if github::is_simulated() {
            Some(github::remembered_simulated(&launcher.login).await?)
        } else {
            None
        };

        Ok(Self {
            simulated,
            readers: HashMap::new(),
        })
    }

    /// The repository that has the name now, as the App sees it. `None` when the App is not
    /// installed on the owner, or sees no repository of that name.
    pub async fn resolve(&mut self, repository: &Repository) -> laravel::Result<Option<ResolvedRepository>> {
        if let Some(person) = &self.simulated {
            return Ok(Some(person.named(repository)));
        }
        let Some(reader) = self.reader(repository.owner()).await? else {
            return Ok(None);
        };

        Ok(match reader.named(repository).await? {
            Named::Repository(resolved) => Some(resolved),
            Named::Nothing | Named::Unseen => None,
        })
    }

    /// What the launcher may do on a repository [`Self::resolve`] found, asked now.
    pub async fn launcher_access(
        &mut self,
        repository: &Repository,
        launcher: &User,
    ) -> laravel::Result<RepositoryAccess> {
        if self.simulated.is_some() {
            return github::simulated_access(&launcher.login, repository).await;
        }
        let Some(reader) = self.reader(repository.owner()).await? else {
            return Ok(RepositoryAccess::None);
        };

        Ok(launcher_access(reader.token(), &repository.to_string(), launcher)
            .await?
            .0)
    }

    /// The `kitchen-setup.toml` of the Box's repository's default branch, read with a token of
    /// the App for that repository alone, by its id, so a renamed repository is read under its
    /// name of today; and only when a ruleset keeps the Box itself from changing it there
    /// ([`DefaultBranch::reviewed`]): the Box's own token may push to its repository.
    pub async fn default_branch_setup(
        &self,
        own: BoxRepository<'_>,
    ) -> laravel::Result<Result<DefaultBranchSetup, BoxTokenRefused>> {
        if let Some(person) = &self.simulated {
            let branch = person.default_branch_for_app(own.name);
            return Ok(Ok(if branch.reviewed {
                DefaultBranchSetup::Reviewed(person.kitchen_setup.clone())
            } else {
                DefaultBranchSetup::Unreviewed { branch: branch.name }
            }));
        }
        let (reading, named) = match mint_one(own, CONTENTS).await? {
            Ok(minted) => minted,
            Err(refused) => return Ok(Err(refused)),
        };
        let branch = github::default_branch_for_app(reading.token.secret(), &named).await?;
        if !branch.reviewed {
            return Ok(Ok(DefaultBranchSetup::Unreviewed { branch: branch.name }));
        }

        Ok(Ok(DefaultBranchSetup::Reviewed(
            github::file_for_app(reading.token.secret(), &named, "kitchen-setup.toml").await?,
        )))
    }

    /// A token for the one repository, that may do `permissions` and nothing else.
    pub async fn mint(
        &self,
        target: BoxRepository<'_>,
        permissions: &GrantPermissions,
    ) -> laravel::Result<Result<GrantedToken, BoxTokenRefused>> {
        if self.simulated.is_some() {
            return Ok(Ok(GrantedToken {
                token: InstallationToken::simulated(),
                expires_at: Timestamp::from(laravel::now()) + 1.hour(),
                repository: target.name.clone(),
                permissions: permissions.clone(),
            }));
        }
        let (minted, named) = match mint_one(target, &permissions.for_mint()).await? {
            Ok(minted) => minted,
            Err(refused) => return Ok(Err(refused)),
        };

        Ok(Ok(GrantedToken {
            permissions: GrantPermissions::minted(&minted.permissions)?,
            repository: named,
            token: minted.token,
            expires_at: minted.expires_at,
        }))
    }

    /// The repository with GitHub's id, asked with `token`, a token of the App for it: a rename
    /// or a transfer follows the id. `None` when GitHub knows no such repository for the token.
    pub async fn repository_by_id(
        &self,
        token: &InstallationToken,
        id: u64,
    ) -> laravel::Result<Option<ResolvedRepository>> {
        if let Some(person) = &self.simulated {
            return Ok(person.by_id(id));
        }

        github::repository_by_id_for_app(token.secret(), id).await
    }

    /// The repository's branches and tags, asked with `token`, a token of the App for it. A
    /// repository with no commit has none.
    pub async fn refs(&self, token: &InstallationToken, repository: &Repository) -> laravel::Result<Vec<GitRef>> {
        if let Some(person) = &self.simulated {
            return github::simulated_refs(person, repository).await;
        }

        github::refs_for_app(token.secret(), repository).await
    }

    /// Whether simulated GitHub answers this source.
    pub fn is_simulated(&self) -> bool {
        self.simulated.is_some()
    }

    async fn reader(&mut self, owner: &str) -> laravel::Result<Option<&RepositoryReader>> {
        let owner = owner.to_ascii_lowercase();
        if !self.readers.contains_key(&owner) {
            let reader = repository_reader(&owner).await?;
            self.readers.insert(owner.clone(), reader);
        }

        Ok(self.readers.get(&owner).and_then(Option::as_ref))
    }
}

/// A token of the App for the one repository with the id, and the name GitHub gives it now.
async fn mint_one(
    repository: BoxRepository<'_>,
    wanted: &[(&str, &str)],
) -> laravel::Result<Result<(Minted, Repository), BoxTokenRefused>> {
    let minted = match mint(repository, &[repository.id], wanted, &[]).await? {
        Ok(minted) => minted,
        Err(refused) => return Ok(Err(refused)),
    };
    let Some(now) = minted.repositories.first() else {
        return Err(laravel::Error::msg("GitHub named no repository for the App's token"));
    };
    let named = now.full_name.parse()?;

    Ok(Ok((minted, named)))
}
