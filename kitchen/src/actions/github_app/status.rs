//! The GitHub App's status as the admin page shows it, for Kitchen admins: the App, where it is
//! installed, and what is missing. The page and `sc kitchen github-app` both take it from here.
//! No secret of the App is in it.

use laravel::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};

use super::{BOX_PERMISSIONS, EVENTS, ORGANIZATION_PERMISSIONS, PACKAGES, PULL_STATUS_PERMISSIONS, permissions};
use crate::actions::github::{GitHubSource, Repository};
use crate::actions::visibility::Viewer;
use crate::config::admission::Admission;
use crate::config::box_token::BoxTokenMode;
use crate::config::github::GitHub;
use crate::models::{AccountType, BoxRecord, GitHubApp, GitHubInstallation, KitchenPolicy, Permissions, User};

/// The props of `GitHubApp/Show`.
#[derive(Debug, Serialize)]
pub struct Status {
    /// Which client signs people in: `simulated`, `configured`, `stored` or `missing`.
    pub sign_in: &'static str,
    pub org: Option<String>,
    pub app: Option<Value>,
    pub installations: Vec<Value>,
    pub missing: Vec<String>,
    pub github_error: Option<String>,
    pub webhook_url: String,
    /// What the Box's token means for required reviews, for the admin to read once.
    pub reviews: &'static str,
    /// Which token a Box gets (`KITCHEN_BOX_TOKEN`). Left out in `app` mode, so an answer of
    /// before #409 and one of an `app` Kitchen are the same.
    #[serde(skip_serializing_if = "BoxTokenMode::is_app")]
    pub box_token: BoxTokenMode,
    /// Who the Kitchen lets in (`KITCHEN_ADMISSION`). Left out under `organization`, so an answer
    /// of before #407 and one of an `organization` Kitchen are the same.
    #[serde(skip_serializing_if = "Admission::is_organization")]
    pub admission: Admission,
    /// Under `network`: how the admin makes the App public, so that any account can install it
    /// (#407). GitHub's API does not say whether an App is public, so it is there for every App.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub make_public: Option<MakePublic>,
}

/// Where and how an admin makes an existing App public. GitHub makes an App public only in its
/// settings, never through the API.
#[derive(Debug, Serialize)]
pub struct MakePublic {
    pub sentence: String,
    pub url: String,
}

/// A Box acts on GitHub as the App, so the App is a second identity beside the launcher (#296).
/// Accepted, and said here in plain words, with what an organization can do about it. Only
/// what GitHub's documentation confirms is named as a remedy.
pub const REVIEWS: &str = "A pull request opened from a Box is authored by this App, not by the person who launched the Box. \
     So where a branch requires one approval, that person can approve and merge it alone, and a Box can approve \
     its launcher's own pull request. To prevent that, require two approvals or a review from a code owner on \
     the branch. GitHub documents no setting that leaves an App's approval out.";

/// The status, for a Kitchen admin; `403` for anyone else. GitHub is asked with the admin's
/// token from `source` where it is at hand; without it the status names fewer repositories, as
/// it does when GitHub fails.
pub async fn status(source: GitHubSource<'_>, user: &User) -> laravel::Result<Status> {
    user.authorize(KitchenPolicy::administer, ()).await?;

    let config = laravel::config();
    let github = config.section::<GitHub>();
    let org = github.org.as_deref();
    let admission = Admission::now();
    // The organization an `organization` Kitchen admits: the App must be installed there and read
    // its members. A `network` Kitchen asks no membership and needs the App on no one account.
    let admitted_org = match admission {
        Admission::Organization => org,
        Admission::Network => None,
    };
    let app = super::stored().await?;
    let sign_in = if github.simulate_token.is_some() {
        "simulated"
    } else if super::has_configured_client() {
        "configured"
    } else if app.is_some() {
        "stored"
    } else {
        "missing"
    };

    // The stored App's permissions are GitHub's answer when it was registered. An owner adds the
    // checks to an App registered before it asked for them on GitHub, so the page asks GitHub
    // what the App asks for now, and whose it is, beside the installations and every repository
    // the page asks about: it adds no wait to theirs. Without that answer it does not judge the
    // checks by the stored permissions, which would stay wrong after the owner added them.
    let mut asking = Asking {
        viewer: Viewer::new(source, user),
        asked: Vec::new(),
        failed: false,
    };
    let (asked_now, asked) = tokio::join!(
        async {
            let app = app.as_ref()?;
            super::installations::asked_now(app)
                .await
                .inspect_err(|error| tracing::warn!("could not ask GitHub what the App asks for: {error}"))
                .ok()
        },
        async {
            let (installations, github_error) = match &app {
                Some(app) => match super::sync(app).await {
                    Ok(installations) => (installations, None),
                    Err(error) => {
                        tracing::warn!("could not ask GitHub where the App is installed: {error}");
                        (
                            GitHubInstallation::all().await?,
                            Some("GitHub did not answer, so this is what its webhooks last said.".to_owned()),
                        )
                    }
                },
                None => (Vec::new(), None),
            };
            let uncovered = match &app {
                Some(_) => uncovered(&installations, &mut asking).await?,
                None => Vec::new(),
            };
            let own: Vec<String> = BoxRecord::query()
                .filter(BoxRecord::user_id.eq(user.id))
                .get()
                .await?
                .into_iter()
                .filter_map(|record| record.target().ok()?.repository().map(ToString::to_string))
                .map(|name| name.to_ascii_lowercase())
                .collect();
            let mut shown = Vec::new();
            for installation in &installations {
                shown.push(installation_props(installation, admitted_org, &own, &mut asking).await);
            }
            Ok::<_, laravel::Error>((installations, github_error, uncovered, shown))
        }
    );
    let (installations, github_error, uncovered, shown) = asked?;
    let web = config.social.github_url.trim_end_matches('/').to_owned();
    let owner = asked_now
        .as_ref()
        .map(|asked_now| (asked_now.owner.clone(), asked_now.owner_type));
    let asked_now = asked_now.map(|asked_now| asked_now.permissions);
    let mut missing = match &app {
        Some(app) => {
            let settings = app_settings_url(app, owner.as_ref(), &installations, org, &web);
            let mut missing = missing(app, asked_now.as_ref(), &installations, admitted_org, admission, &settings);
            missing.extend(uncovered);
            missing
        }
        None if sign_in == "missing" => vec!["The Kitchen has no GitHub App, so nobody can sign in.".to_owned()],
        None if sign_in == "configured" => vec![
            "The Kitchen signs people in with the client ID and secret given at deploy and has no GitHub App of its own, so it launches no Box: a Box gets its GitHub token from the App. Set the App up at /setup/github-app."
                .to_owned(),
        ],
        None => Vec::new(),
    };
    // A client given at deploy that is the stored App's own is no other App: its grants are the
    // ones listed above. Simulated sign-in reads with simulated tokens, so no App's grants matter.
    let other_sign_in_app = sign_in == "configured"
        && app.as_ref().is_some_and(|app| {
            super::configured_client().is_some_and(|client| client.client_id.trim() != app.client_id.trim())
        });
    if other_sign_in_app {
        missing.push(sign_in_app_note());
    }

    let make_public = match (&app, admission) {
        (Some(app), Admission::Network) => Some(make_public(app_settings_url(
            app,
            owner.as_ref(),
            &installations,
            org,
            &web,
        ))),
        _ => None,
    };
    Ok(Status {
        sign_in,
        org: org.map(str::to_owned),
        app: app.as_ref().map(app_props),
        installations: shown,
        missing,
        github_error,
        webhook_url: super::webhook_url(),
        reviews: REVIEWS,
        box_token: BoxTokenMode::now(),
        admission,
        make_public,
    })
}

/// The App's settings on GitHub: under the organization's settings for an App an organization
/// owns, else under the person's own. The owner and whether it is an organization are what GitHub
/// said of the App (`GET /app`), since an App can be transferred after the Kitchen stored it;
/// without that answer the stored owner, and the type of the App's installation on it, when it
/// has one, else whether it is `KITCHEN_GITHUB_ORG`, where the Kitchen creates its App when one is set.
fn app_settings_url(
    app: &GitHubApp,
    said: Option<&(Option<String>, Option<AccountType>)>,
    installations: &[GitHubInstallation],
    org: Option<&str>,
    web: &str,
) -> String {
    let said_owner = said.and_then(|(login, _)| login.as_deref());
    let owner = said_owner.or(app.owner.as_deref()).unwrap_or_default();
    let said_type = said.and_then(|(login, kind)| login.as_ref().and(*kind));
    let on_owner = said_type.or_else(|| {
        installations
            .iter()
            .find(|installation| installation.account.eq_ignore_ascii_case(owner))
            .and_then(|installation| installation.account_type)
    });
    let organization = match on_owner {
        Some(kind) => kind == AccountType::Organization,
        None => org.is_some_and(|org| org.eq_ignore_ascii_case(owner)),
    };
    if organization {
        format!("{web}/organizations/{owner}/settings/apps/{}", app.slug)
    } else {
        format!("{web}/settings/apps/{}", app.slug)
    }
}

/// The App's advanced settings, where its owner makes it public.
fn make_public(settings: String) -> MakePublic {
    let url = format!("{settings}/advanced");
    MakePublic {
        sentence: format!(
            "Any GitHub account installs the App only when it is public. A new App is created public under network admission; an App created before stays private until its owner makes it public: App settings → Advanced → Make public, at {url}. GitHub's API does not say whether an App is public, so this shows for every App."
        ),
        url,
    }
}

/// The most repositories one view of the page asks GitHub about. An installation may select
/// hundreds, each answer is a request with the admin's token, and they are asked one by one.
const ASK_LIMIT: usize = 25;

/// What one view of the page asks GitHub: whether the admin can read a repository, for at most
/// [`ASK_LIMIT`] repositories, and for none after the first answer GitHub failed to give.
struct Asking<'a> {
    viewer: Viewer<'a>,
    asked: Vec<String>,
    failed: bool,
}

enum Answer {
    Reads(bool),
    /// GitHub could not be asked, here or earlier in this view.
    Failed,
    /// The view had asked about [`ASK_LIMIT`] repositories already.
    NotAsked,
}

impl Asking<'_> {
    async fn can_read(&mut self, repository: &Repository) -> Answer {
        if self.failed {
            return Answer::Failed;
        }
        let key = repository.to_string().to_ascii_lowercase();
        if !self.asked.contains(&key) {
            if self.asked.len() >= ASK_LIMIT {
                return Answer::NotAsked;
            }
            self.asked.push(key);
        }
        match self.viewer.can_read(repository).await {
            Ok(reads) => Answer::Reads(reads),
            Err(_) => {
                self.failed = true;
                Answer::Failed
            }
        }
    }
}

fn app_props(app: &GitHubApp) -> Value {
    json!({
        "name": app.name,
        "slug": app.slug,
        "app_id": app.app_id,
        "owner": app.owner,
        "html_url": app.html_url,
        "client_id": app.client_id,
        "created_at": app.created_at.to_string(),
        "install_url": super::install_url(&app.slug),
    })
}

/// The permissions an installation has not granted. Reading members is an organization's
/// permission, and the Kitchen reads only the members of the organization it admits.
fn not_granted(installation: &GitHubInstallation, admitted_org: Option<&str>) -> Vec<String> {
    let on_org = admitted_org.is_some_and(|org| installation.account.eq_ignore_ascii_case(org));
    let organization: &[(&str, &str)] = if on_org { ORGANIZATION_PERMISSIONS } else { &[] };
    let needed: Vec<(&str, &str)> = BOX_PERMISSIONS
        .iter()
        .chain(organization)
        .chain(PULL_STATUS_PERMISSIONS)
        .chain([&PACKAGES])
        .copied()
        .collect();

    installation.permissions.missing(&needed)
}

/// An installation as the page shows it. A Kitchen admin is no reader of every repository, so a
/// selected repository is named only to an admin who has a Box there or whom GitHub lets read
/// it, as in [`missing`]. The others are a count, also when GitHub could not be or was not asked.
async fn installation_props(
    installation: &GitHubInstallation,
    admitted_org: Option<&str>,
    own: &[String],
    asking: &mut Asking<'_>,
) -> Value {
    let mut named = None;
    let mut not_named = 0;
    if let Some(names) = &installation.repositories {
        let mut readable = Vec::new();
        for name in &names.0 {
            let can_read = own.contains(&name.to_ascii_lowercase())
                || match name.parse::<Repository>() {
                    Ok(repository) => matches!(asking.can_read(&repository).await, Answer::Reads(true)),
                    Err(_) => false,
                };
            if can_read {
                readable.push(name);
            } else {
                not_named += 1;
            }
        }
        named = Some(readable);
    }

    json!({
        "account": installation.account,
        "account_type": installation.account_type,
        "repository_selection": installation.repository_selection,
        "repositories": named,
        "repositories_not_named": not_named,
        "suspended": installation.suspended,
        "missing_permissions": not_granted(installation, admitted_org),
    })
}

/// Who accepts a permission on the installation's account: an owner of an organization, or the
/// person whose account it is. A row whose type is not known yet is spoken of as an
/// organization's, as before account types were recorded.
fn who_accepts(installation: &GitHubInstallation) -> String {
    match installation.account_type {
        Some(AccountType::User) => format!("{} accepts it on their own account", installation.account),
        Some(AccountType::Organization) | None => format!("An owner of {} accepts it", installation.account),
    }
}

/// What an admin has to do before the App serves every Box, one sentence each, but for the
/// repositories with a Box and without the App ([`uncovered`]).
fn missing(
    app: &GitHubApp,
    asked_now: Option<&Permissions>,
    installations: &[GitHubInstallation],
    admitted_org: Option<&str>,
    admission: Admission,
    settings: &str,
) -> Vec<String> {
    let mut missing = Vec::new();

    let edit = format!("{settings}/permissions");
    let asked: Vec<_> = permissions()
        .into_iter()
        .filter(|permission| asked_now.is_some() || !PULL_STATUS_PERMISSIONS.contains(permission))
        .collect();
    for permission in asked_now.unwrap_or(&app.permissions).missing(&asked) {
        if is_pull_status(&permission) {
            missing.push(format!(
                "GitHub reports that the App does not ask for the permission {permission} yet, so no installation can grant it.{} The App's owner adds it at {edit} (Repository permissions, Read-only), and then an owner of each account the App is installed on accepts it.",
                covers(&permission)
            ));
        } else {
            missing.push(format!("The App does not ask for the permission {permission}."));
        }
    }
    for event in EVENTS {
        if !app.events.0.iter().any(|subscribed| subscribed == event) {
            missing.push(format!("The App is not subscribed to the {event} event."));
        }
    }

    if let Some(org) = admitted_org
        && !installations
            .iter()
            .any(|installation| installation.account.eq_ignore_ascii_case(org))
    {
        missing.push(format!("The App is not installed on {org}."));
    }
    if admission == Admission::Network && installations.iter().all(|installation| installation.suspended) {
        missing.push(format!(
            "The App is installed on no account yet. An owner of an organization, or a person on their own account, installs it at {}.",
            super::install_url(&app.slug)
        ));
    }
    for installation in installations {
        if installation.suspended {
            missing.push(format!("The installation on {} is suspended.", installation.account));
        }
        for permission in not_granted(installation, admitted_org) {
            let for_boxes = BOX_PERMISSIONS
                .iter()
                .any(|(name, _)| permission.starts_with(&format!("{name}:")));
            let packages = permission.starts_with(&format!("{}:", PACKAGES.0));
            let checks = is_pull_status(&permission);
            let accept = match asked_now {
                // The App does not ask for it: its own line says so, and there is nothing to accept.
                Some(asked_now) if checks && !asked_now.missing(&[pair(&permission)]).is_empty() => continue,
                None if checks => format!(
                    "If the App does not ask for it yet, its owner first adds it at {edit}. Then {}",
                    lowercase_first(&who_accepts(installation))
                ),
                _ => who_accepts(installation),
            };
            missing.push(format!(
                "The installation on {account} has not granted the permission {permission}.{} {accept} at {url}.",
                if for_boxes {
                    " A Box's GitHub token needs it, so a Launch that needs it fails until it is granted."
                } else if packages {
                    " Without it a Box's token pulls no private container image of the owner, and a repository whose kitchen-setup.toml says packages = \"read\" does not launch."
                } else if checks {
                    covers(&permission)
                } else {
                    ""
                },
                account = installation.account,
                url = super::accept_url(installation),
            ));
        }
    }

    missing
}

/// The repositories with a Box that the App is not installed on, one sentence each. A Kitchen
/// admin is no reader of every repository: one is named only to an admin who has a Box there or
/// whom GitHub lets read it, as a Box is on every list.
async fn uncovered(installations: &[GitHubInstallation], asking: &mut Asking<'_>) -> laravel::Result<Vec<String>> {
    let mut missing = Vec::new();
    let mut uncovered: Vec<(String, String, bool)> = Vec::new();
    for record in BoxRecord::all().await? {
        // A Box for a link has no repository to cover.
        let (owner, repo) = record.owner_and_repo()?;
        if owner.is_empty()
            || installations
                .iter()
                .any(|installation| installation.covers(&owner, &repo))
        {
            continue;
        }
        let own = record.user_id == asking.viewer.user.id;
        match uncovered
            .iter_mut()
            .find(|(known_owner, known_repo, _)| *known_owner == owner && *known_repo == repo)
        {
            Some((_, _, has_own)) => *has_own |= own,
            None => uncovered.push((owner, repo, own)),
        }
    }
    uncovered.sort();
    let (mut unreadable, mut unasked, mut over_limit) = (0, 0, 0);
    for (owner, repo, own) in uncovered {
        let readable = match format!("{owner}/{repo}").parse::<Repository>() {
            _ if own => Answer::Reads(true),
            Ok(repository) => asking.can_read(&repository).await,
            Err(_) => Answer::Reads(false),
        };
        match readable {
            Answer::Reads(true) => {
                missing.push(format!("The App is not installed on {owner}/{repo}, which has a Box."));
            }
            Answer::Reads(false) => unreadable += 1,
            Answer::Failed => unasked += 1,
            Answer::NotAsked => over_limit += 1,
        }
    }
    if unreadable > 0 {
        missing.push(format!(
            "The App is not installed on {unreadable} more of the repositories that have a Box. You cannot read them on GitHub, so they are not named."
        ));
    }
    if over_limit > 0 {
        missing.push(format!(
            "The App is not installed on {over_limit} more of the repositories that have a Box. GitHub was not asked about them: this page asks about {ASK_LIMIT} repositories at most."
        ));
    }
    if unasked > 0 {
        missing.push(
            "GitHub could not be asked what you can read, so some repositories that have a Box and lack the App are not named."
                .to_owned(),
        );
    }

    Ok(missing)
}

/// Whether a permission, as `name: level`, is one of [`PULL_STATUS_PERMISSIONS`].
fn is_pull_status(permission: &str) -> bool {
    PULL_STATUS_PERMISSIONS
        .iter()
        .any(|(name, _)| permission.starts_with(&format!("{name}:")))
}

/// Which source of a pull request's checks a permission of [`PULL_STATUS_PERMISSIONS`] reads,
/// as a sentence that follows another. Each reads one source and not the other.
fn covers(permission: &str) -> &'static str {
    match pair(permission).0 {
        "checks" => " It covers check runs (Repository permissions: Checks).",
        _ => " It covers commit statuses (Repository permissions: Commit statuses).",
    }
}

/// A permission as `name: level` back as its pair. Only for names of [`PULL_STATUS_PERMISSIONS`].
fn pair(permission: &str) -> (&str, &str) {
    permission.split_once(": ").unwrap_or((permission, ""))
}

fn lowercase_first(sentence: &str) -> String {
    let mut chars = sentence.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// What a sign-in App given at deploy (`--github-client-id`) needs for a pull request's checks.
/// The cards and the background refresh read a pull request with the token a person signed in
/// with, which reads with that App's permissions, not the Kitchen's own App's. The Kitchen holds
/// no credential of that App that says what it asks for or what its installations grant, so the
/// page states what it needs and does not judge it.
fn sign_in_app_note() -> String {
    let client = super::configured_client()
        .map(|client| client.client_id)
        .unwrap_or_default();
    format!(
        "People sign in with the GitHub App given at deploy (client ID {client}), and the Box cards and the background refresh read a pull request's checks with their sign-in tokens. So that App needs checks: read (check runs) and statuses: read (commit statuses) too. The Kitchen cannot see what that App is granted: check it on GitHub. Its owner adds them in the App's settings (Permissions & events, Repository permissions: Checks and Commit statuses, Read-only), and then an owner of each account it is installed on accepts them: {SIGN_IN_APP_DOCS}"
    )
}

const SIGN_IN_APP_DOCS: &str =
    "https://docs.github.com/en/apps/maintaining-github-apps/modifying-a-github-app-registration";
