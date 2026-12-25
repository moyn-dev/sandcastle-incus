use std::collections::BTreeMap;

use laravel::http::client;
use laravel::model::create;
use laravel::url;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{jwt, setup_link};
use crate::actions::github::{self, RepositoryAccess};
use crate::actions::launch::Packages;
use crate::config::admission::Admission;
use crate::config::github::GitHub;
use crate::models::{Events, GitHubApp, GitHubInstallation, Permissions};

/// What a Box's installation token may do on its one repository when its launcher can write
/// there: clone and push, open and check out pull requests, read and comment on its issue.
/// GitHub requires `metadata` with any repository permission. A launcher who can only read gets
/// each of these at `read` ([`box_permissions`]).
pub const BOX_PERMISSIONS: &[(&str, &str)] = &[
    ("contents", "write"),
    ("issues", "write"),
    ("metadata", "read"),
    ("pull_requests", "write"),
];

/// What a Box's token may do with the container packages of its repository's owner, unless the
/// repository's `kitchen-setup.toml` says `packages = "none"`. Read only: GHCR pulls.
pub const PACKAGES: (&str, &str) = ("packages", "read");

/// What the Kitchen reads of its organization: the membership check.
pub const ORGANIZATION_PERMISSIONS: &[(&str, &str)] = &[("members", "read")];

/// What the Kitchen reads to show a pull request's checks on its Box's card and in Warnings
/// (ADR-0007). A Box's default App token never gets them; a repository's reviewed
/// `[[github.grants]]` can ask for them, and a launcher token carries them (PR #611). An installation that has not granted them still
/// serves every Box; its private repositories' pull requests show `checks: none`.
pub const PULL_STATUS_PERMISSIONS: &[(&str, &str)] = &[("checks", "read"), ("statuses", "read")];

/// What the App asks GitHub for: what a Box needs, what the Kitchen reads of the
/// organization and of a pull request's checks. The manifest, the setup page and the status page read this, and a Box's mint
/// reads [`BOX_PERMISSIONS`], so the two cannot drift.
pub fn permissions() -> Vec<(&'static str, &'static str)> {
    let mut all: Vec<_> = BOX_PERMISSIONS
        .iter()
        .chain(ORGANIZATION_PERMISSIONS)
        .chain(PULL_STATUS_PERMISSIONS)
        .chain([&PACKAGES])
        .copied()
        .collect();
    all.sort_unstable();

    all
}

/// What a Box's GitHub token may do on its repository: what its launcher can do there, never
/// more than [`BOX_PERMISSIONS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BoxAccess {
    Read,
    Write,
}

/// Whether a Box's token at `token` access may also reach a repository where its launcher has
/// `theirs`. One token has one access for all its repositories, so a repository joins only when
/// the launcher has at least the token's access there: the token never gives more than the
/// launcher has anywhere it reaches.
pub fn admits(token: BoxAccess, theirs: RepositoryAccess) -> bool {
    BoxAccess::of(theirs).is_some_and(|theirs| theirs >= token)
}

impl BoxAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }

    pub(super) fn parse(word: &str) -> Option<Self> {
        match word {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            _ => None,
        }
    }

    /// The Box's access for a launcher's. `None` for a launcher without access: no Box token.
    pub fn of(access: RepositoryAccess) -> Option<Self> {
        match access {
            RepositoryAccess::None => None,
            RepositoryAccess::Read => Some(Self::Read),
            RepositoryAccess::Write | RepositoryAccess::Admin => Some(Self::Write),
        }
    }
}

/// What a Box's token asks GitHub for: `required` or no token, and `if_granted` where the App's
/// installation has granted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxWants {
    pub required: Vec<(&'static str, &'static str)>,
    pub if_granted: Vec<(&'static str, &'static str)>,
}

/// What a Box's token asks for at the launcher's access to its repository, and for the owner's
/// container packages as its `kitchen-setup.toml` says.
pub fn box_permissions(access: BoxAccess, packages: Packages) -> BoxWants {
    let mut required: Vec<_> = on_its_repository(access).collect();
    let mut if_granted = Vec::new();
    match packages {
        Packages::Read => required.push(PACKAGES),
        Packages::Default => if_granted.push(PACKAGES),
        Packages::None => {}
    }

    BoxWants { required, if_granted }
}

/// [`BOX_PERMISSIONS`] at the launcher's access.
pub(super) fn on_its_repository(access: BoxAccess) -> impl Iterator<Item = (&'static str, &'static str)> {
    BOX_PERMISSIONS.iter().map(move |&(name, level)| match access {
        BoxAccess::Write => (name, level),
        BoxAccess::Read => (name, "read"),
    })
}

/// The webhook events that keep a Box's title and state current. GitHub sends installation
/// events to every App without being asked.
pub const EVENTS: &[&str] = &["issues", "pull_request"];

/// GitHub allows 34 characters for an App's name.
const NAME_LENGTH: usize = 34;

pub fn webhook_url() -> String {
    url::to("/api/github/webhook")
}

/// The App the Kitchen asks GitHub to create. GitHub shows it to the operator, who may change
/// the name, and creates it on their word. Under `network` admission it is public, so any
/// account can install it (#407); an installation grants nothing without a person who reaches
/// the Kitchen.
pub fn manifest() -> Value {
    let config = laravel::config();
    let org = config.section::<GitHub>().org.clone();
    let name: String = match &org {
        Some(org) => format!("{} {org}", config.app.name),
        None => config.app.name.clone(),
    }
    .chars()
    .take(NAME_LENGTH)
    .collect();

    json!({
        "name": name,
        "url": url::to("/"),
        "description": "Launches a Box on Sandcastle for a repository, an issue or a pull request.",
        "public": Admission::now() == Admission::Network,
        "hook_attributes": { "url": webhook_url(), "active": true },
        "redirect_url": url::to("/setup/github-app/callback"),
        "callback_urls": [url::to("/auth/github/callback")],
        "setup_url": url::to("/admin/github-app"),
        "setup_on_update": false,
        "request_oauth_on_install": false,
        "default_permissions": permissions().into_iter().collect::<BTreeMap<_, _>>(),
        "default_events": EVENTS,
    })
}

/// Where the operator's browser posts the manifest: the organization's page for a new App, or
/// the person's own when the Kitchen has no organization.
pub fn creation_url(state: &str) -> String {
    let config = laravel::config();
    let web = config.social.github_url.trim_end_matches('/');

    match &config.section::<GitHub>().org {
        Some(org) => format!("{web}/organizations/{org}/settings/apps/new?state={state}"),
        None => format!("{web}/settings/apps/new?state={state}"),
    }
}

/// GitHub did not hand over an App for the code, or handed over one the Kitchen cannot use.
#[derive(Debug, thiserror::Error)]
#[error("GitHub did not hand over the App ({reason}).")]
pub struct ConversionRefused {
    pub reason: String,
}

#[derive(Deserialize)]
struct Conversion {
    id: u64,
    slug: String,
    name: String,
    owner: Option<Owner>,
    html_url: Option<String>,
    client_id: String,
    client_secret: String,
    webhook_secret: Option<String>,
    pem: String,
    #[serde(default)]
    permissions: BTreeMap<String, String>,
    #[serde(default)]
    events: Vec<String>,
}

#[derive(Deserialize)]
struct Owner {
    login: String,
}

/// Trades the code GitHub sent back for the new App and stores it in place of any App before
/// it. GitHub accepts a code once, within an hour.
pub async fn convert(code: &str) -> laravel::Result<Result<GitHubApp, ConversionRefused>> {
    let refuse = |reason: &str| {
        Ok(Err(ConversionRefused {
            reason: reason.to_owned(),
        }))
    };
    // The code becomes part of a URL path.
    if code.is_empty() || code.len() > 200 || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return refuse("the code is malformed");
    }

    let response = client::post(format!("{}/app-manifests/{code}/conversions", github::api_url()))
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .await?;
    if !response.successful() {
        return refuse(&format!("HTTP {}", response.status().as_u16()));
    }
    let Ok(conversion) = response.json::<Conversion>() else {
        return refuse("the answer is not an App");
    };
    let Some(webhook_secret) = conversion.webhook_secret.filter(|secret| !secret.is_empty()) else {
        return refuse("the App has no webhook secret");
    };
    if jwt::key_pair(&conversion.pem).is_err() {
        return refuse("the private key is not an RSA key");
    }

    // The new App is stored first, so a failure here leaves the Kitchen with the App it had.
    let app = create!(GitHubApp {
        app_id: conversion.id,
        slug: conversion.slug,
        name: conversion.name,
        owner: conversion.owner.map(|owner| owner.login),
        html_url: conversion.html_url,
        client_id: conversion.client_id,
        client_secret: conversion.client_secret,
        webhook_secret: webhook_secret,
        private_key: conversion.pem,
        permissions: (Permissions(conversion.permissions)),
        events: (Events(conversion.events)),
    })
    .await?;
    GitHubApp::query().filter(GitHubApp::id.ne(app.id)).delete().await?;
    GitHubInstallation::query().delete().await?;
    setup_link::forget().await?;

    Ok(Ok(app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_reaches_a_repository_only_where_its_launcher_has_at_least_the_tokens_access() {
        use BoxAccess::{Read, Write};
        let table = [
            (Read, RepositoryAccess::None, false),
            (Read, RepositoryAccess::Read, true),
            (Read, RepositoryAccess::Write, true),
            (Read, RepositoryAccess::Admin, true),
            (Write, RepositoryAccess::None, false),
            (Write, RepositoryAccess::Read, false),
            (Write, RepositoryAccess::Write, true),
            (Write, RepositoryAccess::Admin, true),
        ];

        for (token, theirs, admitted) in table {
            assert_eq!(
                admits(token, theirs),
                admitted,
                "a {token:?} token and a launcher with {theirs:?}"
            );
        }
    }
}
