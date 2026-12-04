use std::collections::{BTreeMap, BTreeSet};

use laravel::auth::social::Token;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::refresh::SIMULATED_REFRESH_TOKEN;
use super::{Issue, Person, Repository, RepositoryAccess};
use crate::models::TargetState;

const ACCESS_PREFIX: &str = "simulated:";

/// A person as simulated GitHub knows them. The simulated token carries the whole person, so
/// every GitHub question asked with that token, in a request or in a queued job, gets the same
/// answer without shared state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SimulatedPerson {
    pub login: String,
    pub member: bool,
    #[serde(default)]
    pub repositories: BTreeMap<Repository, RepositoryAccess>,
    #[serde(default)]
    pub issues: BTreeSet<(Repository, u64)>,
    /// Numbers that are pull requests. GitHub's issues API lists them as issues too.
    #[serde(default)]
    pub pulls: BTreeSet<(Repository, u64)>,
    /// Issues and pull requests that are closed, and pull requests that are merged. Every other
    /// one is open.
    #[serde(default)]
    pub closed: BTreeSet<(Repository, u64)>,
    #[serde(default)]
    pub merged: BTreeSet<(Repository, u64)>,
}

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
            // So a simulated Box renews its token through the Kitchen as a real one does.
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
        })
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
