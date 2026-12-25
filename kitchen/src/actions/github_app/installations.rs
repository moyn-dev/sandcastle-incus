//! Where the App is installed, and the App's own tokens. An installation token is for reads
//! that have no person behind them, such as an issue's state during cleanup, and is what a Box
//! holds (`box_token.rs`). Everything the Kitchen does for a person uses that person's token,
//! which is why this token has a type of its own and no function that takes a person's token
//! accepts it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::LazyLock;

use laravel::http::client::{self, PendingRequest};
use laravel::model::{create, update};
use laravel::time::{Timestamp, ToSpan};
use laravel::{cache, crypt};
use regex::Regex;
use serde::Deserialize;
use serde_json::json;

use super::{PULL_STATUS_PERMISSIONS, jwt};
use crate::actions::github::{self, Repository, ResolvedRepository};
use crate::config::github::GitHub;
use crate::models::{
    AccountType, GitHubApp, GitHubInstallation, Permissions, RepositoryNames, RepositorySelection, TargetState,
};

/// What a token for a read without a person may do.
const READ_ONLY: &[(&str, &str)] = &[
    ("contents", "read"),
    ("issues", "read"),
    ("metadata", "read"),
    ("pull_requests", "read"),
];

/// What the token that asks which repository has a name may do, and nothing else.
const METADATA: &[(&str, &str)] = &[("metadata", "read")];

/// What the token that asks about a member of the organization may do, and nothing else.
const MEMBERS: &[(&str, &str)] = &[("members", "read")];

/// A cached token is dropped this long before GitHub ends it.
const MARGIN_MINUTES: i64 = 5;

/// The most pages of 100 repositories read for one installation.
const REPOSITORY_PAGES: u32 = 20;

/// The longest installation token the Kitchen takes. GitHub's are about 520 characters since
/// 2026 and vary with what they carry.
const TOKEN_LENGTH: usize = 4096;

/// A short-lived token of the App's installation.
#[derive(Clone)]
pub struct InstallationToken(String);

impl InstallationToken {
    /// The shape of an installation token, for this type and for redaction
    /// (`actions::redact`), so that every token the Kitchen hands on is one it removes whole
    /// from what a browser sees. GitHub says to treat the token as opaque: it was `ghs_` and 36
    /// letters and digits, and is `ghs_<app id>_<JWT>` since 2026, with `.`, `-` and `_` in it.
    /// The pattern takes those and the rest of base64 (`+`, `/`, `=`, `~`), and nothing that ends
    /// a JSON string or a shell word. It also takes the `ghu_` of a GitHub App's user token, which
    /// a Box holds in `launcher` mode (#409): it is the one rule for every token a Box is handed.
    pub const PATTERN: &str = r"gh[su]_[A-Za-z0-9._~+/=-]{20,}";

    /// GitHub's answer to a mint, if it is an installation token: [`Self::PATTERN`] and nothing
    /// else, of a bounded length. An error page, an empty answer, a second line or a token of
    /// another alphabet is none, and the mint fails.
    pub(super) fn parse(token: String) -> Option<Self> {
        Self::shaped(&token).then_some(Self(token))
    }

    /// Whether `token` is [`Self::PATTERN`] whole, of a bounded length: what a Box may be handed.
    pub fn shaped(token: &str) -> bool {
        static WHOLE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(&format!("^(?:{})$", InstallationToken::PATTERN)).expect("the token pattern compiles")
        });
        // `$` also matches before a last newline.
        token.len() <= TOKEN_LENGTH && !token.ends_with('\n') && WHOLE.is_match(token)
    }

    /// A token simulated GitHub hands out, of the same shape, that reaches nothing.
    pub(super) fn simulated() -> Self {
        Self(format!("ghs_{}", laravel::str::random(36)))
    }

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
    #[error("The Kitchen's GitHub App is not installed on {repository}. Install it there at {install_url}.")]
    NotInstalled {
        repository: Repository,
        install_url: String,
    },
}

/// The slug simulated GitHub's App has when the Kitchen stored none. Its link reaches nothing,
/// like simulated GitHub's tokens.
const SIMULATED_SLUG: &str = "kitchen-simulated";

/// Where a person installs the App on an account of theirs, or asks an organization to: GitHub's
/// install page of the App's `slug`. Every link to install the App is this one.
pub fn install_url(slug: &str) -> String {
    let config = laravel::config();
    let web = config.social.github_url.trim_end_matches('/');

    format!("{web}/apps/{slug}/installations/new")
}

/// [`install_url`] of the stored App, or of simulated GitHub's. `None` without either.
pub async fn install_link() -> laravel::Result<Option<String>> {
    Ok(match super::stored().await? {
        Some(app) => Some(install_url(&app.slug)),
        None if github::is_simulated() => Some(install_url(SIMULATED_SLUG)),
        None => None,
    })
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

/// GitHub's `account` of an installation.
#[derive(Deserialize)]
pub(super) struct Account {
    pub login: String,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
}

/// Records one installation as GitHub describes it. `repositories` is `None` to keep what is
/// recorded, and so is an account type GitHub did not name.
pub(super) async fn record(
    installation_id: u64,
    account: &Account,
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
    let account_type = AccountType::from_github(account.kind.as_deref())
        .or_else(|| existing.as_ref().and_then(|existing| existing.account_type));
    let account = account.login.as_str();

    match existing {
        Some(mut installation) => {
            update!(installation {
                account: account,
                account_type: account_type,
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
                account_type: account_type,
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

/// How long the status page waits for `GET /app` before it gives the instructions that need no
/// answer: a GitHub that stalls on it never costs the page its installations.
const ASKED_NOW_SECONDS: i64 = 5;

/// What GitHub says of the App now (`GET /app`): the permissions it asks for, and whether its
/// owner is an organization or a person. The stored App's permissions are GitHub's answer at
/// registration, and an owner may change them on GitHub after it.
pub(super) struct AskedNow {
    pub permissions: Permissions,
    /// The App's owner now: an App can be transferred after the Kitchen stored it.
    pub owner: Option<String>,
    pub owner_type: Option<AccountType>,
}

pub(super) async fn asked_now(app: &GitHubApp) -> laravel::Result<AskedNow> {
    #[derive(Deserialize)]
    struct Owner {
        login: Option<String>,
        #[serde(rename = "type")]
        kind: Option<String>,
    }
    #[derive(Deserialize)]
    struct App {
        #[serde(default)]
        permissions: BTreeMap<String, String>,
        owner: Option<Owner>,
    }

    let request = api(app, "/app")?;
    let response = laravel::task::timeout(ASKED_NOW_SECONDS.seconds(), async {
        Ok::<_, laravel::Error>(request.await?)
    })
    .await??;
    if !response.successful() {
        return Err(laravel::Error::msg(format!(
            "GitHub answered HTTP {} for the App",
            response.status().as_u16()
        )));
    }
    let answer = response.json::<App>()?;
    let (owner, kind) = answer.owner.map_or((None, None), |owner| (owner.login, owner.kind));

    Ok(AskedNow {
        permissions: Permissions(answer.permissions),
        owner: owner.filter(|login| !login.is_empty()),
        owner_type: AccountType::from_github(kind.as_deref()),
    })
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
                &installation.account,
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

    let Some(token) = mint(app, installation_id, Reach::All, READ_ONLY).await? else {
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

pub(super) struct Minted {
    pub token: InstallationToken,
    pub expires_at: Timestamp,
    /// What GitHub says the token may do.
    pub permissions: Permissions,
    /// The repositories GitHub says the token is for, when it is for chosen ones.
    pub repositories: Vec<MintedRepository>,
    /// GitHub's `repository_selection` of the installation, as this mint answered it.
    pub repository_selection: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct MintedRepository {
    pub id: u64,
    pub full_name: String,
}

/// Which of the installation's repositories a token is for.
#[derive(Clone, Copy)]
pub(super) enum Reach<'a> {
    All,
    Named(&'a Repository),
    /// GitHub's ids of the repositories. An id stays when its repository is renamed and is
    /// another one for a repository created again under the same name. [`mint`] hands out a
    /// token for ids only when GitHub's answer names exactly these.
    Ids(&'a [u64]),
}

/// Whether GitHub's answer names exactly the repositories that were asked for, in any order.
fn names_exactly(answered: &[MintedRepository], asked: &[u64]) -> bool {
    let answered: BTreeSet<u64> = answered.iter().map(|repository| repository.id).collect();
    let wanted: BTreeSet<u64> = asked.iter().copied().collect();

    answered.len() == asked.len() && answered == wanted
}

/// Asks GitHub for a token of the installation that may do `permissions`, for one repository or
/// for all of the installation's. `None` when GitHub knows no such installation, the
/// installation cannot reach the repository, or it was not granted a permission.
pub(super) async fn mint(
    app: &GitHubApp,
    installation_id: u64,
    reach: Reach<'_>,
    permissions: &[(&str, &str)],
) -> laravel::Result<Option<Minted>> {
    #[derive(Deserialize)]
    struct Answer {
        token: String,
        expires_at: Timestamp,
        #[serde(default)]
        permissions: BTreeMap<String, String>,
        #[serde(default)]
        repositories: Option<Vec<MintedRepository>>,
        #[serde(default)]
        repository_selection: Option<String>,
    }

    let mut body = json!({ "permissions": permissions.iter().copied().collect::<BTreeMap<_, _>>() });
    match reach {
        Reach::All => {}
        Reach::Named(repository) => body["repositories"] = json!([repository.name()]),
        Reach::Ids(ids) => body["repository_ids"] = json!(ids),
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
    let Some(token) = InstallationToken::parse(answer.token) else {
        return Err(laravel::Error::msg(
            "GitHub answered a mint with something that is no installation token",
        ));
    };

    let repositories = answer.repositories.unwrap_or_default();
    // Here and not in a caller, so that no caller can hand on a token for ids without it.
    if let Reach::Ids(asked) = reach
        && !names_exactly(&repositories, asked)
    {
        return Err(laravel::Error::msg(format!(
            "GitHub minted a token that is not for exactly the repositories with the ids {asked:?}. It was handed \
             to nobody."
        )));
    }

    Ok(Some(Minted {
        token,
        expires_at: answer.expires_at,
        permissions: Permissions(answer.permissions),
        repositories,
        repository_selection: answer.repository_selection,
    }))
}

/// Where an owner of the installation's account reviews and accepts the App's permissions: the
/// organization's settings, or the person's own, by the account's type. A row recorded before
/// its type was known counts as an organization's when it is on `KITCHEN_GITHUB_ORG`, until the
/// next sync records the type.
pub fn accept_url(installation: &GitHubInstallation) -> String {
    let config = laravel::config();
    let web = config.social.github_url.trim_end_matches('/');
    let is_org = match installation.account_type {
        Some(kind) => kind == AccountType::Organization,
        None => config
            .section::<GitHub>()
            .org
            .as_deref()
            .is_some_and(|org| org.eq_ignore_ascii_case(&installation.account)),
    };

    if is_org {
        format!(
            "{web}/organizations/{}/settings/installations/{}",
            installation.account, installation.installation_id
        )
    } else {
        format!("{web}/settings/installations/{}", installation.installation_id)
    }
}

/// The App's own read-only token for the repository. It is kept, encrypted, until shortly
/// before GitHub ends it.
pub async fn installation_token(repository: &Repository) -> laravel::Result<Result<InstallationToken, AppUnavailable>> {
    let Some(app) = super::stored().await? else {
        return Ok(Err(AppUnavailable::NoApp));
    };
    let covering = |installations| covering(installations, repository);
    // The records decide before the cache does, so a token is not handed out for an installation
    // that was suspended or removed. A record may be missing or stale when a webhook was lost,
    // so GitHub is asked once.
    let mut synced = false;
    let mut installation = covering(GitHubInstallation::all().await?);
    let (key, minted) = loop {
        let Some(found) = installation.take() else {
            if synced {
                return Ok(Err(AppUnavailable::NotInstalled {
                    repository: repository.clone(),
                    install_url: install_url(&app.slug),
                }));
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
        let mut may = READ_ONLY.to_vec();
        // An installation that has not accepted the checks yet still serves the read without them.
        if found.permissions.missing(PULL_STATUS_PERMISSIONS).is_empty() {
            may.extend(PULL_STATUS_PERMISSIONS);
        }
        if let Some(minted) = mint(&app, found.installation_id, Reach::Named(repository), &may).await? {
            break (key, minted);
        }
    };

    let seconds = minted.expires_at.as_second() - Timestamp::from(laravel::now()).as_second() - MARGIN_MINUTES * 60;
    if seconds > 0 {
        cache::put(&key, crypt::encrypt_string(minted.token.secret())?, seconds.seconds()).await?;
    }

    Ok(Ok(minted.token))
}

fn covering(installations: Vec<GitHubInstallation>, repository: &Repository) -> Option<GitHubInstallation> {
    installations
        .into_iter()
        .find(|installation| installation.covers(repository.owner(), repository.name()))
}

/// Whether an installation of the App that is not suspended covers the repository, by the
/// records, and when they show none, by GitHub's answer once, as for [`installation_token`].
/// `false` without an App. A GitHub App's user token (`ghu_`) writes only where the App is
/// installed, so a launcher-mode Box pushes only where this is `true` (#407).
pub async fn installed_on(repository: &Repository) -> laravel::Result<bool> {
    let Some(app) = super::stored().await? else {
        return Ok(false);
    };
    if covering(GitHubInstallation::all().await?, repository).is_some() {
        return Ok(true);
    }

    Ok(covering(sync(&app).await?, repository).is_some())
}

/// Whether an installation of the App that is not suspended is on the account, by the records,
/// and when they show none, by GitHub's answer once, as a Box's token is minted
/// (`box_token::mint`). `false` without an App.
pub async fn installed_on_account(account: &str) -> laravel::Result<bool> {
    let Some(app) = super::stored().await? else {
        return Ok(false);
    };
    let on_account = |installations: Vec<GitHubInstallation>| {
        installations
            .iter()
            .any(|installation| !installation.suspended && installation.account.eq_ignore_ascii_case(account))
    };
    if on_account(GitHubInstallation::all().await?) {
        return Ok(true);
    }

    Ok(on_account(sync(&app).await?))
}

/// The App as it is installed on an account, for asking which repository has a name now when no
/// person is there to ask with their token (`kitchen secrets:leftovers`).
pub struct RepositoryReader {
    token: InstallationToken,
    sees_all: bool,
}

/// What GitHub tells the App about a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    /// The repository that has the name now, or had it last: GitHub follows a rename.
    Repository(ResolvedRepository),
    /// The installation reaches all of the account's repositories and none has the name.
    Nothing,
    /// The installation is on selected repositories and sees none of that name. There may be one
    /// it was not given.
    Unseen,
}

/// `None` when the Kitchen has no App, or the App has no installation on the account that is not
/// suspended, or GitHub gives that installation no token. The records are checked against GitHub
/// once when they show no installation, as for [`installation_token`].
pub async fn repository_reader(account: &str) -> laravel::Result<Option<RepositoryReader>> {
    let Some(app) = super::stored().await? else {
        return Ok(None);
    };
    let on_account = |installations: Vec<GitHubInstallation>| {
        installations
            .into_iter()
            .find(|installation| !installation.suspended && installation.account.eq_ignore_ascii_case(account))
    };
    let installation = match on_account(GitHubInstallation::all().await?) {
        Some(installation) => Some(installation),
        None => on_account(sync(&app).await?),
    };
    let Some(installation) = installation else {
        return Ok(None);
    };
    let minted = mint(&app, installation.installation_id, Reach::All, METADATA).await?;

    // The Kitchen's own record of the selection is kept by webhooks, and one may have been missed.
    // Only GitHub's word in this answer makes a `404` mean that the name has no repository.
    Ok(minted.map(|minted| RepositoryReader {
        sees_all: minted.repository_selection.as_deref() == Some("all"),
        token: minted.token,
    }))
}

impl RepositoryReader {
    /// The token it asks with, for a further question about one of the repositories.
    pub(super) fn token(&self) -> &InstallationToken {
        &self.token
    }

    /// The token itself, for the upstream refresh's reads of public repositories (#574), where an
    /// authorized `304` costs no rate limit.
    pub fn secret(&self) -> &str {
        self.token.secret()
    }

    pub async fn named(&self, repository: &Repository) -> laravel::Result<Named> {
        Ok(match github::resolve_for_app(self.token.secret(), repository).await? {
            Some(resolved) => Named::Repository(resolved),
            None if self.sees_all => Named::Nothing,
            None => Named::Unseen,
        })
    }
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
        let Some(minted) = mint(&self.app, self.installation_id, Reach::All, MEMBERS).await? else {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(ids: &[u64]) -> Vec<MintedRepository> {
        ids.iter()
            .map(|&id| MintedRepository {
                id,
                full_name: format!("moyn-dev/r{id}"),
            })
            .collect()
    }

    #[test]
    fn an_answer_counts_only_when_it_names_exactly_the_ids_asked_for() {
        let table: [(&[u64], &[u64], bool); 9] = [
            (&[1], &[1], true),
            (&[1, 2, 3], &[1, 2, 3], true),
            (&[3, 1, 2], &[1, 2, 3], true),
            // One is missing: a Box would go without a repository and nobody would know.
            (&[1, 2], &[1, 2, 3], false),
            // One more: a Box would reach a repository nobody checked.
            (&[1, 2, 3, 4], &[1, 2, 3], false),
            // As many, and another one among them.
            (&[1, 2, 4], &[1, 2, 3], false),
            (&[1, 1, 2], &[1, 2, 3], false),
            (&[], &[1], false),
            (&[2], &[1], false),
        ];

        for (named, asked, exact) in table {
            assert_eq!(
                names_exactly(&answered(named), asked),
                exact,
                "GitHub names {named:?} for {asked:?}"
            );
        }
    }
}
