use std::collections::{BTreeMap, BTreeSet};

use laravel::auth::social::Token;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Person, Repository, RepositoryAccess};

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
            refresh: None,
            expires_at: None,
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

    pub(super) fn has_issue(&self, repository: &Repository, number: u64) -> bool {
        self.access(repository) >= RepositoryAccess::Read && self.issues.contains(&(repository.clone(), number))
    }
}
