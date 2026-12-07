//! Where the App is installed, and the App's own tokens. An installation token is for reads
//! that have no person behind them, such as an issue's state during cleanup, and is what a Box
//! holds ([`box_token`]). Everything the Kitchen does for a person uses that person's token,
//! which is why this token has a type of its own and no function that takes a person's token
//! accepts it.

use std::collections::BTreeMap;
use std::fmt;

use laravel::http::client::{self, PendingRequest};
use laravel::model::{create, update};
use laravel::time::{Timestamp, ToSpan};
use laravel::{cache, crypt, str};
use serde::Deserialize;
use serde_json::json;

use super::jwt;
use crate::actions::github::{self, Repository};
use crate::config::github::GitHub;
use crate::models::{
    BoxAccess, GitHubApp, GitHubInstallation, Permissions, RepositoryNames, RepositorySelection, TargetState,
};

/// What a token for a read without a person may do.
const READ_ONLY: &[(&str, &str)] = &[
    ("contents", "read"),
    ("issues", "read"),
    ("metadata", "read"),
    ("pull_requests", "read"),
];

/// What the token that asks about a member of the organization may do, and nothing else.
const MEMBERS: &[(&str, &str)] = &[("members", "read")];

/// A cached token is dropped this long before GitHub ends it.
const MARGIN_MINUTES: i64 = 5;

/// The most pages of 100 repositories read for one installation.
const REPOSITORY_PAGES: u32 = 20;

/// The App's own short-lived, read-only token for one repository.
#[derive(Clone)]
pub struct InstallationToken(String);

impl InstallationToken {
    pub fn secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for InstallationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InstallationToken([redacted])")
    }
}

/// Why the Kitchen has no token of its own for a repository.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppUnavailable {
    #[error("This Kitchen has no GitHub App of its own.")]
    NoApp,
    #[error("The Kitchen's GitHub App is not installed on {0}.")]
    NotInstalled(Repository),
}

fn api(app: &GitHubApp, path: &str) -> laravel::Result<PendingRequest> {
    Ok(client::get(format!("{}{path}", github::api_url()))
        .token(jwt::app_jwt(app)?)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name))
}

#[derive(Deserialize)]
struct Installation {
    id: u64,
    account: Account,
    #[serde(default)]
    repository_selection: Option<String>,
    #[serde(default)]
    permissions: BTreeMap<String, String>,
    #[serde(default)]
    suspended_at: Option<String>,
}

#[derive(Deserialize)]
struct Account {
    login: String,
}

/// Records one installation as GitHub describes it. `repositories` is `None` to keep what is
/// recorded.
pub(super) async fn record(
    installation_id: u64,
    account: &str,
    selection: RepositorySelection,
    permissions: BTreeMap<String, String>,
    suspended: bool,
    repositories: Option<Vec<String>>,
) -> laravel::Result<GitHubInstallation> {
    let existing = GitHubInstallation::first_where(GitHubInstallation::installation_id.eq(installation_id)).await?;
    let repositories = if selection == RepositorySelection::All {
        None
    } else {
        repositories
            .map(RepositoryNames)
            .or_else(|| existing.as_ref().and_then(|existing| existing.repositories.clone()))
    };
    let permissions = Permissions(permissions);

    match existing {
        Some(mut installation) => {
            update!(installation {
                account: account,
                repository_selection: selection,
                repositories: repositories,
                permissions: permissions,
                suspended: suspended,
            })
            .await?;
            Ok(installation)
        }
        None => {
            create!(GitHubInstallation {
                installation_id: installation_id,
                account: account,
                repository_selection: selection,
                repositories: repositories,
                permissions: permissions,
                suspended: suspended,
            })
            .await
        }
    }
}

pub(super) async fn forget(installation_id: u64) -> laravel::Result<()> {
    GitHubInstallation::query()
        .filter(GitHubInstallation::installation_id.eq(installation_id))
        .delete()
        .await?;

    Ok(())
}

/// Asks GitHub where the App is installed and makes the records match: webhooks keep them
/// current, and this repairs what a missed webhook left wrong.
pub async fn sync(app: &GitHubApp) -> laravel::Result<Vec<GitHubInstallation>> {
    let response = api(app, "/app/installations")?.query([("per_page", "100")]).await?;
    if !response.successful() {
        return Err(laravel::Error::msg(format!(
            "GitHub answered HTTP {} for the App's installations",
            response.status().as_u16()
        )));
    }
    let installations: Vec<Installation> = response.json()?;

    let mut records = Vec::new();
    for installation in installations {
        let suspended = installation.suspended_at.is_some();
        let selection = RepositorySelection::from_github(installation.repository_selection.as_deref());
        let repositories = if selection == RepositorySelection::Selected && !suspended {
            selected_repositories(app, installation.id).await?
        } else {
            None
        };
        records.push(
            record(
                installation.id,
                &installation.account.login,
                selection,
                installation.permissions,
                suspended,
                repositories,
            )
            .await?,
        );
    }

    let kept: Vec<u64> = records.iter().map(|record| record.installation_id).collect();
    GitHubInstallation::query()
        .filter(GitHubInstallation::installation_id.is_not_in(kept))
        .delete()
        .await?;

    Ok(records)
}

/// The repositories of an installation on selected ones. `None` when GitHub gives no token to
/// list them with, as for an installation that has not granted a permission: the recorded list
/// then stays.
async fn selected_repositories(app: &GitHubApp, installation_id: u64) -> laravel::Result<Option<Vec<String>>> {
    #[derive(Deserialize)]
    struct Page {
        repositories: Vec<Listed>,
    }
    #[derive(Deserialize)]
    struct Listed {
        full_name: String,
    }

    let Some(token) = mint(app, installation_id, None, READ_ONLY).await? else {
        return Ok(None);
    };
    let mut names = Vec::new();
    for page in 1..=REPOSITORY_PAGES {
        let response = client::get(format!("{}/installation/repositories", github::api_url()))
            .token(token.token.secret())
            .accept("application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
            .user_agent(&laravel::config().app.name)
            .query([("per_page", "100".to_owned()), ("page", page.to_string())])
            .await?;
        if !response.successful() {
            return Err(laravel::Error::msg(format!(
                "GitHub answered HTTP {} for an installation's repositories",
                response.status().as_u16()
            )));
        }
        let listed: Page = response.json()?;
        let full = listed.repositories.len() == 100;
        names.extend(listed.repositories.into_iter().map(|repository| repository.full_name));
        if !full {
            break;
        }
    }

    Ok(Some(names))
}

struct Minted {
    token: InstallationToken,
    expires_at: Timestamp,
    /// What GitHub says the token may do.
    permissions: Permissions,
}

/// Asks GitHub for a token of the installation that may do `permissions`, for one repository or
/// for all of the installation's. `None` when GitHub knows no such installation, the
/// installation cannot reach the repository, or it was not granted a permission.
async fn mint(
    app: &GitHubApp,
    installation_id: u64,
    repository: Option<&Repository>,
    permissions: &[(&str, &str)],
) -> laravel::Result<Option<Minted>> {
    #[derive(Deserialize)]
    struct Answer {
        token: String,
        expires_at: Timestamp,
        #[serde(default)]
        permissions: BTreeMap<String, String>,
    }

    let mut body = json!({ "permissions": permissions.iter().copied().collect::<BTreeMap<_, _>>() });
    if let Some(repository) = repository {
        body["repositories"] = json!([repository.name()]);
    }
    let response = client::post(format!(
        "{}/app/installations/{installation_id}/access_tokens",
        github::api_url()
    ))
    .token(jwt::app_jwt(app)?)
    .accept("application/vnd.github+json")
    .header("x-github-api-version", "2022-11-28")
    .user_agent(&laravel::config().app.name)
    .json(body)
    .await?;
    match response.status().as_u16() {
        200..=299 => {}
        404 | 422 => return Ok(None),
        status => {
            return Err(laravel::Error::msg(format!(
                "GitHub answered HTTP {status} for an installation token"
            )));
        }
    }
    let answer: Answer = response.json()?;

    Ok(Some(Minted {
        token: InstallationToken(answer.token),
        expires_at: answer.expires_at,
        permissions: Permissions(answer.permissions),
    }))
}

/// The token a Box holds: the App's, for the Box's one repository, for an hour.
#[derive(Debug, Clone)]
pub struct BoxToken {
    pub token: InstallationToken,
    pub expires_at: Timestamp,
}

/// Why the Kitchen gives a Box no token. There is no other token to give it instead: a Box never
/// gets a person's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoxTokenRefused {
    #[error("{0} A Box gets its GitHub token from the Kitchen's own GitHub App.")]
    Unavailable(AppUnavailable),
    #[error(
        "The Kitchen's GitHub App installation on {account} has not granted {}, which a Box needs. An owner of {account} accepts {} on GitHub at {accept_url}. The Kitchen's GitHub App page (/admin/github-app) lists what is missing.",
        missing.join(", "),
        if missing.len() == 1 { "it" } else { "them" }
    )]
    NotGranted {
        account: String,
        missing: Vec<String>,
        accept_url: String,
    },
}

/// Where an owner of the installation's account reviews and accepts the App's permissions.
pub fn accept_url(installation: &GitHubInstallation) -> String {
    let config = laravel::config();
    let web = config.social.github_url.trim_end_matches('/');
    let is_org = config
        .section::<GitHub>()
        .org
        .as_deref()
        .is_some_and(|org| org.eq_ignore_ascii_case(&installation.account));

    if is_org {
        format!(
            "{web}/organizations/{}/settings/installations/{}",
            installation.account, installation.installation_id
        )
    } else {
        format!("{web}/settings/installations/{}", installation.installation_id)
    }
}

/// Mints a Box's token: for `repository` alone, with [`super::box_permissions`] at the
/// launcher's access, never cached, so no two Boxes share one. A permission the installation
/// has not granted, or a token GitHub narrowed below what was asked, is refused with what to
/// accept. Simulated GitHub hands out a token of the same shape that reaches nothing.
pub async fn box_token(
    repository: &Repository,
    access: BoxAccess,
) -> laravel::Result<Result<BoxToken, BoxTokenRefused>> {
    if github::is_simulated() {
        return Ok(Ok(BoxToken {
            token: InstallationToken(format!("ghs_{}", str::random(36))),
            expires_at: Timestamp::from(laravel::now()) + 1.hour(),
        }));
    }

    let Some(app) = super::stored().await? else {
        return Ok(Err(BoxTokenRefused::Unavailable(AppUnavailable::NoApp)));
    };
    let wanted = super::box_permissions(access);
    let covering = |installations: Vec<GitHubInstallation>| {
        installations
            .into_iter()
            .find(|installation| installation.covers(repository.owner(), repository.name()))
    };
    let not_granted = |installation: &GitHubInstallation, missing: Vec<String>| BoxTokenRefused::NotGranted {
        account: installation.account.clone(),
        missing,
        accept_url: accept_url(installation),
    };

    // The records may be stale when a webhook was lost: GitHub is asked once before a refusal.
    let mut synced = false;
    let mut installation = covering(GitHubInstallation::all().await?);
    loop {
        let Some(found) = installation.take() else {
            if synced {
                return Ok(Err(BoxTokenRefused::Unavailable(AppUnavailable::NotInstalled(
                    repository.clone(),
                ))));
            }
            synced = true;
            installation = covering(sync(&app).await?);
            continue;
        };
        let missing = found.permissions.missing(&wanted);
        if !missing.is_empty() {
            if synced {
                return Ok(Err(not_granted(&found, missing)));
            }
            synced = true;
            installation = covering(sync(&app).await?);
            continue;
        }

        let Some(minted) = mint(&app, found.installation_id, Some(repository), &wanted).await? else {
            if synced {
                return Err(laravel::Error::msg(format!(
                    "GitHub refused the Kitchen's GitHub App a token for {repository}"
                )));
            }
            synced = true;
            installation = covering(sync(&app).await?);
            continue;
        };
        let narrowed = minted.permissions.missing(&wanted);
        if !narrowed.is_empty() {
            return Ok(Err(not_granted(&found, narrowed)));
        }

        return Ok(Ok(BoxToken {
            token: minted.token,
            expires_at: minted.expires_at,
        }));
    }
}

/// The App's own read-only token for the repository. It is kept, encrypted, until shortly
/// before GitHub ends it.
pub async fn installation_token(repository: &Repository) -> laravel::Result<Result<InstallationToken, AppUnavailable>> {
    let Some(app) = super::stored().await? else {
        return Ok(Err(AppUnavailable::NoApp));
    };
    let covering = |installations: Vec<GitHubInstallation>| {
        installations
            .into_iter()
            .find(|installation| installation.covers(repository.owner(), repository.name()))
    };
    // The records decide before the cache does, so a token is not handed out for an installation
    // that was suspended or removed. A record may be missing or stale when a webhook was lost,
    // so GitHub is asked once.
    let mut synced = false;
    let mut installation = covering(GitHubInstallation::all().await?);
    let (key, minted) = loop {
        let Some(found) = installation.take() else {
            if synced {
                return Ok(Err(AppUnavailable::NotInstalled(repository.clone())));
            }
            synced = true;
            installation = covering(sync(&app).await?);
            continue;
        };
        let key = format!(
            "github-app:{}:{}:token:{}",
            app.app_id,
            found.installation_id,
            repository.to_string().to_ascii_lowercase()
        );
        if let Some(encrypted) = cache::get::<String>(&key).await?
            && let Ok(token) = crypt::decrypt_string(&encrypted)
        {
            return Ok(Ok(InstallationToken(token)));
        }
        if let Some(minted) = mint(&app, found.installation_id, Some(repository), READ_ONLY).await? {
            break (key, minted);
        }
    };

    let seconds = minted.expires_at.as_second() - Timestamp::from(laravel::now()).as_second() - MARGIN_MINUTES * 60;
    if seconds > 0 {
        cache::put(&key, crypt::encrypt_string(minted.token.secret())?, seconds.seconds()).await?;
    }

    Ok(Ok(minted.token))
}

/// The App as it is installed on an organization with leave to read its members: what the
/// Kitchen asks GitHub with about a person who is not there to be asked.
pub struct MembersReader {
    app: GitHubApp,
    installation_id: u64,
}

/// `None` when the Kitchen has no App, the App is not installed on the organization, or the
/// installation was not granted `members: read`. It reads the records only, which GitHub's
/// webhooks and the admin page keep current, and asks GitHub nothing.
pub async fn members_reader(org: &str) -> laravel::Result<Option<MembersReader>> {
    let Some(app) = super::stored().await? else {
        return Ok(None);
    };
    let installation = GitHubInstallation::all().await?.into_iter().find(|installation| {
        !installation.suspended
            && installation.account.eq_ignore_ascii_case(org)
            && installation.permissions.missing(MEMBERS).is_empty()
    });

    Ok(installation.map(|installation| MembersReader {
        app,
        installation_id: installation.installation_id,
    }))
}

/// How long GitHub has to answer about a member. The answer is asked for inside a request of
/// `sc`, which waits for it.
const MEMBER_SECONDS: i64 = 5;

/// What GitHub said when asked about a login.
enum Asked {
    Answer(github::Membership),
    /// The login is no member, or is another account's. That says nothing about the person
    /// until the login is known to be theirs still.
    NotTheirs(String),
}

impl MembersReader {
    /// Whether the person is an active member of the organization, by the rule of sign-in: the
    /// membership's state is `active`. GitHub is asked by login, and the Kitchen's record of a
    /// login goes stale when the person renames their account. So a login that is no member, or
    /// another account's, is looked up again by the account's id before the person counts as
    /// gone.
    pub async fn membership(&self, org: &str, login: &str, github_id: u64) -> laravel::Result<github::Membership> {
        let answer = match self.asked(org, login, github_id).await? {
            Asked::Answer(membership) => return Ok(membership),
            Asked::NotTheirs(answer) => answer,
        };
        let renamed = self
            .login_of(github_id)
            .await?
            .filter(|current| !current.eq_ignore_ascii_case(login));
        let Some(current) = renamed else {
            return Ok(github::Membership::Inactive { answer });
        };

        Ok(match self.asked(org, &current, github_id).await? {
            Asked::Answer(membership) => membership,
            Asked::NotTheirs(answer) => github::Membership::Inactive { answer },
        })
    }

    async fn asked(&self, org: &str, login: &str, github_id: u64) -> laravel::Result<Asked> {
        #[derive(Deserialize)]
        struct Answer {
            state: String,
            user: Member,
        }
        #[derive(Deserialize)]
        struct Member {
            id: u64,
        }

        let response = self.get(&format!("/orgs/{org}/memberships/{login}")).await?;
        // GitHub answers `404` for a person who is no member. Every other refusal, a rate limit
        // among them, says nothing about the person.
        match response.status().as_u16() {
            200..=299 => {}
            404 => return Ok(Asked::NotTheirs("HTTP 404".to_owned())),
            status => {
                return Err(laravel::Error::msg(format!(
                    "GitHub answered HTTP {status} for a membership"
                )));
            }
        }
        let answer: Answer = response.json()?;
        if answer.user.id != github_id {
            return Ok(Asked::NotTheirs(format!("the login {login} is another account's now")));
        }
        if answer.state != "active" {
            return Ok(Asked::Answer(github::Membership::Inactive {
                answer: format!("membership {}", answer.state),
            }));
        }

        Ok(Asked::Answer(github::Membership::Active))
    }

    /// The login the account has now. `None` when GitHub knows no such account.
    async fn login_of(&self, github_id: u64) -> laravel::Result<Option<String>> {
        #[derive(Deserialize)]
        struct Account {
            login: String,
        }

        let response = self.get(&format!("/user/{github_id}")).await?;
        match response.status().as_u16() {
            200..=299 => Ok(Some(response.json::<Account>()?.login)),
            404 => Ok(None),
            status => Err(laravel::Error::msg(format!(
                "GitHub answered HTTP {status} for an account"
            ))),
        }
    }

    /// A token GitHub no longer takes is dropped, so the next ask mints a new one and does not
    /// fail for as long as the old one would have been kept.
    async fn get(&self, path: &str) -> laravel::Result<client::Response> {
        let token = self.token().await?;
        let response = client::get(format!("{}{path}", github::api_url()))
            .token(token.secret())
            .accept("application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
            .user_agent(&laravel::config().app.name)
            .timeout(MEMBER_SECONDS.seconds())
            .await?;
        if response.status() == 401 {
            cache::forget(&self.token_key()).await?;
        }

        Ok(response)
    }

    fn token_key(&self) -> String {
        format!("github-app:{}:{}:members", self.app.app_id, self.installation_id)
    }

    async fn token(&self) -> laravel::Result<InstallationToken> {
        let key = self.token_key();
        if let Some(encrypted) = cache::get::<String>(&key).await?
            && let Ok(token) = crypt::decrypt_string(&encrypted)
        {
            return Ok(InstallationToken(token));
        }
        let Some(minted) = mint(&self.app, self.installation_id, None, MEMBERS).await? else {
            return Err(laravel::Error::msg(
                "GitHub gave the App no token to read the organization's members with",
            ));
        };
        let seconds = minted.expires_at.as_second() - Timestamp::from(laravel::now()).as_second() - MARGIN_MINUTES * 60;
        if seconds > 0 {
            cache::put(&key, crypt::encrypt_string(minted.token.secret())?, seconds.seconds()).await?;
        }

        Ok(minted.token)
    }
}

/// An issue or pull request as GitHub knows it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetStatus {
    pub title: String,
    pub state: TargetState,
}

/// The state of a repository's issue or pull request, read with the App's own token. `None`
/// when the repository has no such number.
pub async fn target_status(
    repository: &Repository,
    number: u64,
) -> laravel::Result<Result<Option<TargetStatus>, AppUnavailable>> {
    #[derive(Deserialize)]
    struct Answer {
        title: String,
        state: String,
        pull_request: Option<Pull>,
    }
    #[derive(Deserialize)]
    struct Pull {
        merged_at: Option<String>,
    }

    let token = match installation_token(repository).await? {
        Ok(token) => token,
        Err(unavailable) => return Ok(Err(unavailable)),
    };
    let response = client::get(format!("{}/repos/{repository}/issues/{number}", github::api_url()))
        .token(token.secret())
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .await?;
    match response.status().as_u16() {
        200..=299 => {}
        404 | 410 => return Ok(Ok(None)),
        status => {
            return Err(laravel::Error::msg(format!(
                "GitHub answered HTTP {status} for an issue"
            )));
        }
    }
    let answer: Answer = response.json()?;
    let merged = answer.pull_request.is_some_and(|pull| pull.merged_at.is_some());

    Ok(Ok(Some(TargetStatus {
        title: answer.title,
        state: target_state(&answer.state, merged),
    })))
}

pub(super) fn target_state(state: &str, merged: bool) -> TargetState {
    match state {
        "open" => TargetState::Open,
        _ if merged => TargetState::Merged,
        _ => TargetState::Closed,
    }
}
