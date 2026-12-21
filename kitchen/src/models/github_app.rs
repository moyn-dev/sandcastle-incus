use std::collections::BTreeMap;

use laravel::crypt::Encrypted;
use laravel::db;
use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// The Kitchen's own GitHub App, as GitHub handed it over at setup. There is at most one. The
/// three secrets are encrypted with `APP_KEY` and never leave the Kitchen.
#[model(table = "github_apps")]
pub struct GitHubApp {
    pub id: u64,
    /// GitHub's ID of the App.
    pub app_id: u64,
    pub slug: String,
    pub name: String,
    /// The account the App belongs to.
    pub owner: Option<String>,
    pub html_url: Option<String>,
    pub client_id: String,
    #[serde(skip)]
    pub client_secret: Encrypted<String>,
    #[serde(skip)]
    pub webhook_secret: Encrypted<String>,
    /// The App's RSA private key, PEM.
    #[serde(skip)]
    pub private_key: Encrypted<String>,
    pub permissions: Permissions,
    pub events: Events,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Where the App is installed: one row per account that installed it.
#[model(table = "github_installations")]
pub struct GitHubInstallation {
    pub id: u64,
    /// GitHub's ID of the installation.
    pub installation_id: u64,
    /// The organization or person the App is installed on.
    pub account: String,
    /// GitHub's `account.type`. `None` for a row recorded before the column, until the next
    /// sync, and for a type the Kitchen does not know.
    pub account_type: Option<AccountType>,
    pub repository_selection: RepositorySelection,
    /// The selected repositories' full names. `None` when the selection is `all`, or when
    /// GitHub has not said yet which were selected.
    pub repositories: Option<RepositoryNames>,
    pub permissions: Permissions,
    pub suspended: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl GitHubInstallation {
    /// Whether an installation token of this installation can reach the repository.
    pub fn covers(&self, owner: &str, repo: &str) -> bool {
        if self.suspended || !self.account.eq_ignore_ascii_case(owner) {
            return false;
        }
        if self.repository_selection == RepositorySelection::All {
            return true;
        }
        let full_name = format!("{owner}/{repo}");

        self.repositories
            .as_ref()
            .is_some_and(|names| names.0.iter().any(|name| name.eq_ignore_ascii_case(&full_name)))
    }
}

/// What kind of GitHub account an installation is on, or a repository's owner is (#407).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum AccountType {
    Organization,
    User,
}

impl AccountType {
    /// GitHub's `type` of an account. `None` for anything else, such as an enterprise.
    pub fn from_github(kind: Option<&str>) -> Option<Self> {
        match kind {
            Some("Organization") => Some(Self::Organization),
            Some("User") => Some(Self::User),
            _ => None,
        }
    }
}

/// Which of the account's repositories the installation may reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum RepositorySelection {
    All,
    Selected,
}

impl RepositorySelection {
    /// GitHub's `repository_selection`.
    pub fn from_github(selection: Option<&str>) -> Self {
        match selection {
            Some("selected") => Self::Selected,
            _ => Self::All,
        }
    }
}

/// GitHub's permission names with the level granted: `read`, `write` or `admin`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, db::Json)]
pub struct Permissions(pub BTreeMap<String, String>);

impl Permissions {
    /// What of `needed` is not granted here, as `name: level`.
    pub fn missing(&self, needed: &[(&str, &str)]) -> Vec<String> {
        let rank = |level: &str| match level {
            "read" => 1,
            "write" => 2,
            "admin" => 3,
            _ => 0,
        };

        needed
            .iter()
            .filter(|(name, level)| self.0.get(*name).map_or(0, |granted| rank(granted)) < rank(level))
            .map(|(name, level)| format!("{name}: {level}"))
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, db::Json)]
pub struct Events(pub Vec<String>);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, db::Json)]
pub struct RepositoryNames(pub Vec<String>);
