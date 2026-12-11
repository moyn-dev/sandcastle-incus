use std::collections::{BTreeMap, BTreeSet};

use laravel::auth::social::Token;
use laravel::cache;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Issue, IssueState, Person, PullRequest, Repository, RepositoryAccess, ResolvedRepository};
use crate::models::TargetState;

const ACCESS_PREFIX: &str = "simulated:";

/// The refresh token a simulated sign-in carries, as a real one does.
const SIMULATED_REFRESH_TOKEN: &str = "simulated_refresh_token";

/// Where simulated GitHub keeps who left the organization. A simulated token carries its person
/// as they were when it was issued, so it cannot say that they left afterwards.
const ROSTER: &str = "database";

/// Records whether simulated GitHub counts the login as a member from now on.
pub async fn set_member(login: &str, member: bool) -> laravel::Result<()> {
    let store = cache::store(ROSTER)?;
    if member {
        store.forget(&left_key(login)).await?;
    } else {
        store.put(&left_key(login), true, (10 * 365).days()).await?;
    }

    Ok(())
}

/// Whether simulated GitHub was told that the login left the organization.
pub async fn left(login: &str) -> laravel::Result<bool> {
    cache::store(ROSTER)?.has(&left_key(login)).await
}

/// Records what simulated GitHub lets the login do on the repository from now on. A renewal has
/// no person's token to read it from, so a Launch notes it here and a test changes it.
pub async fn set_access(login: &str, repository: &Repository, access: RepositoryAccess) -> laravel::Result<()> {
    cache::store(ROSTER)?
        .put(&access_key(login, repository), access, (10 * 365).days())
        .await
}

/// What simulated GitHub lets the login do on the repository now. An error while the repository
/// is in trouble ([`set_trouble`]).
pub async fn access(login: &str, repository: &Repository) -> laravel::Result<RepositoryAccess> {
    troubled(repository).await?;

    Ok(cache::store(ROSTER)?
        .get(&access_key(login, repository))
        .await?
        .unwrap_or(RepositoryAccess::None))
}

/// From now on simulated GitHub answers an error to every question about the repository, as
/// GitHub does when it fails. `false` ends that.
pub async fn set_trouble(repository: &Repository, trouble: bool) -> laravel::Result<()> {
    let store = cache::store(ROSTER)?;
    if trouble {
        store.put(&trouble_key(repository), true, (10 * 365).days()).await?;
    } else {
        store.forget(&trouble_key(repository)).await?;
    }

    Ok(())
}

pub(super) async fn troubled(repository: &Repository) -> laravel::Result<()> {
    if cache::store(ROSTER)?.has(&trouble_key(repository)).await? {
        return Err(laravel::Error::msg(format!(
            "simulated GitHub answered HTTP 502 about {repository}"
        )));
    }

    Ok(())
}

/// Notes which sibling repositories the Box token that simulated GitHub just handed out for
/// `own` would reach. The simulated token itself reaches nothing, so this is where a test and
/// the E2E read what a real one would be for.
pub async fn note_reach(own: &Repository, siblings: &[String]) -> laravel::Result<()> {
    cache::store(ROSTER)?
        .put(&reach_key(own), siblings.to_vec(), (10 * 365).days())
        .await
}

/// The sibling repositories the last simulated Box token for `own` would reach. `None` when
/// none was handed out.
pub async fn reach(own: &Repository) -> laravel::Result<Option<Vec<String>>> {
    cache::store(ROSTER)?.get(&reach_key(own)).await
}

fn trouble_key(repository: &Repository) -> String {
    format!(
        "simulated-github:trouble:{}",
        repository.to_string().to_ascii_lowercase()
    )
}

fn reach_key(own: &Repository) -> String {
    format!("simulated-github:reach:{}", own.to_string().to_ascii_lowercase())
}

fn access_key(login: &str, repository: &Repository) -> String {
    format!(
        "simulated-github:access:{}:{}",
        login.to_ascii_lowercase(),
        repository.to_string().to_ascii_lowercase()
    )
}

fn left_key(login: &str) -> String {
    format!("simulated-github:left:{}", login.to_ascii_lowercase())
}

/// A person as simulated GitHub knows them. The simulated token carries the whole person, so
/// every GitHub question asked with that token, in a request or in a queued job, gets the same
/// answer without shared state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SimulatedPerson {
    pub login: String,
    pub member: bool,
    #[serde(default)]
    pub repositories: BTreeMap<Repository, RepositoryAccess>,
    /// The id of a repository that does not have the one its name gives. Two sign-ins that give
    /// two names one id are a rename; one name with two ids is a new repository under an old name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repository_ids: BTreeMap<Repository, u64>,
    /// When a repository was created, for one that is not as old as [`CREATED_LONG_AGO`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repository_created: BTreeMap<Repository, Timestamp>,
    #[serde(default)]
    pub issues: BTreeSet<(Repository, u64)>,
    /// Numbers that are pull requests. GitHub's issues API lists them as issues too.
    #[serde(default)]
    pub pulls: BTreeSet<(Repository, u64)>,
    /// Pull requests whose head branch is in another repository.
    #[serde(default)]
    pub forks: BTreeSet<(Repository, u64)>,
    /// The `kitchen-setup.toml` of every repository the person can read, on every branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kitchen_setup: Option<String>,
    /// Issues and pull requests that are closed. Every other one is open.
    #[serde(default)]
    pub closed: BTreeSet<(Repository, u64)>,
    /// Pull requests that were merged.
    #[serde(default)]
    pub merged: BTreeSet<(Repository, u64)>,
}

/// When simulated GitHub says a repository was created, unless a sign-in says otherwise: before
/// the Kitchen stored any secret, so the repository is older than every value.
pub const CREATED_LONG_AGO: &str = "2008-01-01T00:00:00Z";

impl SimulatedPerson {
    /// The same ID the Auth App's simulated GitHub gives the login, so one simulated person is
    /// one GitHub account across Sandcastle.
    pub fn id(&self) -> u64 {
        let sum = Sha256::digest(format!("sandcastle-simulated-github:{}", self.login));
        let mut first = [0; 8];
        first.copy_from_slice(&sum[..8]);

        u64::from_be_bytes(first) >> 1
    }

    pub fn person(&self) -> Person {
        Person {
            id: self.id(),
            login: self.login.clone(),
            name: None,
            avatar_url: None,
        }
    }

    pub fn token(&self) -> laravel::Result<Token> {
        Ok(Token {
            access: format!("{ACCESS_PREFIX}{}", serde_json::to_string(self)?),
            refresh: Some(SIMULATED_REFRESH_TOKEN.to_owned()),
            expires_at: Some(Timestamp::from(laravel::now()) + 8.hours()),
            scopes: Vec::new(),
        })
    }

    pub(super) fn from_token(token: &Token) -> Option<Self> {
        let person = token.access.strip_prefix(ACCESS_PREFIX)?;

        serde_json::from_str(person).ok()
    }

    pub(super) fn access(&self, repository: &Repository) -> RepositoryAccess {
        self.repositories
            .get(repository)
            .copied()
            .unwrap_or(RepositoryAccess::None)
    }

    /// The repository of this name, when the person can see it. Without an id of its own it has
    /// the one its lower-case name gives, the same at every sign-in and for every person.
    pub fn resolve(&self, repository: &Repository) -> Option<(ResolvedRepository, RepositoryAccess)> {
        let access = self.access(repository);
        if access < RepositoryAccess::Read {
            return None;
        }
        let id = self.repository_ids.get(repository).copied().unwrap_or_else(|| {
            let name = repository.to_string().to_ascii_lowercase();
            let sum = Sha256::digest(format!("sandcastle-simulated-github-repository:{name}"));
            let mut first = [0; 8];
            first.copy_from_slice(&sum[..8]);

            u64::from_be_bytes(first) >> 1
        });

        let created_at = self
            .repository_created
            .get(repository)
            .copied()
            .unwrap_or_else(|| CREATED_LONG_AGO.parse().expect("a timestamp"));

        Some((
            ResolvedRepository {
                id,
                repository: repository.clone(),
                created_at,
            },
            access,
        ))
    }

    pub(super) fn file(&self, repository: &Repository, name: &str) -> Option<String> {
        if name != "kitchen-setup.toml" || self.access(repository) < RepositoryAccess::Read {
            return None;
        }

        self.kitchen_setup.clone()
    }

    pub(super) fn issue(&self, repository: &Repository, number: u64) -> Option<Issue> {
        if self.access(repository) < RepositoryAccess::Read {
            return None;
        }
        let key = (repository.clone(), number);
        let is_pull_request = self.pulls.contains(&key);
        if !is_pull_request && !self.issues.contains(&key) {
            return None;
        }

        Some(Issue {
            title: format!(
                "Simulated {} {number}",
                if is_pull_request { "pull request" } else { "issue" }
            ),
            is_pull_request,
            state: if is_pull_request && self.merged.contains(&key) {
                IssueState::Merged
            } else if self.closed.contains(&key) {
                IssueState::Closed
            } else {
                IssueState::Open
            },
        })
    }

    pub(super) fn pull_request(&self, repository: &Repository, number: u64) -> Option<PullRequest> {
        let key = (repository.clone(), number);
        if self.access(repository) < RepositoryAccess::Read || !self.pulls.contains(&key) {
            return None;
        }

        Some(PullRequest {
            title: format!("Simulated pull request {number}"),
            head_branch: format!("simulated/{number}"),
            from_fork: self.forks.contains(&key),
        })
    }

    pub(super) fn default_branch(&self, repository: &Repository) -> Option<String> {
        (self.access(repository) >= RepositoryAccess::Read).then(|| "main".to_owned())
    }

    pub(super) fn state(&self, repository: &Repository, number: u64) -> Option<TargetState> {
        self.issue(repository, number)?;
        let key = (repository.clone(), number);

        Some(if self.merged.contains(&key) {
            TargetState::Merged
        } else if self.closed.contains(&key) {
            TargetState::Closed
        } else {
            TargetState::Open
        })
    }
}
