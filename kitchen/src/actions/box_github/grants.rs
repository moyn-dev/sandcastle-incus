//! A Box's ask for a grant (#435): one more token, for one repository, with permissions from
//! `github_app::GRANTABLE`, beside the Box's main token. `POST /api/github-token/grants` with
//! the Box's renewal secret, the repository and the permissions.

use std::net::IpAddr;

use laravel::prelude::StatusCode;

use super::{NoLauncher, by_secret, launcher_of};
use crate::actions::boxes::Audience;
use crate::actions::github::{self, Repository};
use crate::actions::github_app::{
    self, AppUnavailable, BoxAccess, BoxRepository, BoxTokenRefused, GrantPermissions, GrantTarget, GrantedToken,
    Level, Named, RepositoryReader,
};
use crate::actions::launch::{KitchenSetup, python_repr};
use crate::actions::membership;
use crate::config::box_token::BoxTokenMode;
use crate::models::{BoxRecord, User};

#[derive(Debug, Clone)]
pub struct Ask {
    pub target: GrantTarget,
    pub permissions: GrantPermissions,
}

impl Ask {
    pub fn parse(repository: &str, permissions: &str) -> Result<Self, String> {
        let Some(target) = GrantTarget::parse(repository) else {
            return Err(format!(
                "{} is not a repository name, or owner/name.",
                python_repr(repository)
            ));
        };
        let permissions = GrantPermissions::parse(permissions.split_whitespace())
            .map_err(|bad| format!("The ask's permissions are refused: {bad}."))?;
        if permissions.is_empty() {
            return Err(
                "The ask names no permission. Ask for one or more as name:level, such as workflows:write.".to_owned(),
            );
        }

        Ok(Self { target, permissions })
    }

    fn entry(&self, owner: &str, target: &Repository) -> String {
        let repository = if target.owner().eq_ignore_ascii_case(owner) {
            target.name().to_owned()
        } else {
            target.to_string()
        };
        let permissions: Vec<String> = self
            .permissions
            .to_string()
            .split(' ')
            .map(|word| format!("\"{word}\""))
            .collect();

        format!(
            "[[github.grants]]\nrepository = \"{repository}\"\npermissions = [{}]",
            permissions.join(", ")
        )
    }
}

const APP_MUST_ASK: &str = "An owner can accept only what the Kitchen's GitHub App itself asks for: if it does not ask \
     for this permission yet, a Kitchen admin adds it to the App on GitHub first (from /admin/github-app).";

#[derive(Debug, thiserror::Error)]
pub enum AskRefused {
    #[error("The Kitchen knows no Box with this renewal secret. Launch the Box again to get a new one.")]
    Unknown,
    #[error("The Box's launcher is no longer a member of the organization, so the Box gets no grant.")]
    LauncherLeft,
    #[error(
        "The Kitchen could not confirm for {hours} hours that {login} is still a member of the organization, so the Box gets no grant now. When {login} signs in to the Kitchen, the Box may ask again.",
        hours = membership::CEILING_HOURS,
        login = .0
    )]
    LauncherUnconfirmed(String),
    #[error(
        "Grants are not available in launcher mode: this Box holds its launcher's own GitHub token, which reaches what the launcher reaches."
    )]
    LauncherMode,
    #[error("{0}")]
    Malformed(String),
    #[error(
        "The Kitchen's GitHub App sees no repository {0}: there is none of that name, or the App is not installed on {owner} or was not given it.",
        owner = .0.owner()
    )]
    NoRepository(Repository),
    #[error(
        "{target} is not this Box's repository, {own}, and only a Box that its launcher alone reaches may hold a token for another repository. Launch a Box whose kitchen-setup.toml names sibling repositories in [github] repositories: such a Box is its launcher's alone."
    )]
    SharedBox { own: Repository, target: Repository },
    #[error(
        "The default branch of {own} does not approve {permissions} on {target} for its Boxes. To approve it, add this to kitchen-setup.toml on the default branch of {own}:\n\n{entry}"
    )]
    NotApproved {
        own: Repository,
        target: Repository,
        permissions: GrantPermissions,
        entry: String,
    },
    #[error("The kitchen-setup.toml on the default branch of {own} is refused, so it approves no grant: {reason}")]
    Unreadable { own: Repository, reason: String },
    #[error(
        "{login} cannot {} {target} on GitHub now, so the Box they launched gets no grant there.",
        match .needs { Level::Read => "read", Level::Write => "write to" }
    )]
    LauncherCannot {
        login: String,
        target: Repository,
        needs: Level,
    },
    #[error(
        "The Kitchen's GitHub App is not installed on {owner}, or its installation does not reach {0}, so it gives no token for it.",
        owner = .0.owner()
    )]
    NotInstalled(Repository),
    #[error(
        "The Kitchen could not ask GitHub about {0} now, or got no token from it, so the Box gets no grant yet. Ask again."
    )]
    GitHubFailed(Repository),
    #[error("{}", token_words(.0))]
    Token(BoxTokenRefused),
}

impl From<NoLauncher> for AskRefused {
    fn from(refused: NoLauncher) -> Self {
        match refused {
            NoLauncher::Unknown => Self::Unknown,
            NoLauncher::Left => Self::LauncherLeft,
            NoLauncher::Unconfirmed(login) => Self::LauncherUnconfirmed(login),
        }
    }
}

fn token_words(refused: &BoxTokenRefused) -> String {
    match refused {
        BoxTokenRefused::NotGranted { .. } => format!("{refused} {APP_MUST_ASK}"),
        _ => refused.to_string(),
    }
}

impl AskRefused {
    pub fn is_for_now(&self) -> bool {
        matches!(self, Self::GitHubFailed(_) | Self::Token(_))
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::Malformed(_) => StatusCode::BAD_REQUEST,
            refused if refused.is_for_now() => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::FORBIDDEN,
        }
    }

    fn outcome(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown secret",
            Self::LauncherLeft => "launcher left the organization",
            Self::LauncherUnconfirmed(_) => "membership not confirmed",
            Self::LauncherMode => "launcher mode",
            Self::Malformed(_) => "malformed",
            Self::NoRepository(_) => "no repository",
            Self::SharedBox { .. } => "box not launcher-alone",
            Self::NotApproved { .. } => "not approved",
            Self::Unreadable { .. } => "kitchen-setup.toml refused",
            Self::LauncherCannot { .. } => "launcher has no access",
            Self::NotInstalled(_) => "not installed",
            Self::GitHubFailed(_) => "GitHub failed",
            Self::Token(_) => "App cannot mint",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    DefaultBranch,
}

/// A Box asks for a token for one repository. Every ask is logged with its Box, the repository
/// as asked, the caller's address and the outcome; never the secret or the token.
pub async fn ask(
    secret: &str,
    repository: &str,
    permissions: &str,
    client: IpAddr,
) -> laravel::Result<Result<GrantedToken, AskRefused>> {
    let (matched, record) = by_secret(secret).await?;
    let Some(record) = record else {
        tracing::info!(%client, secret = "unknown", outcome = AskRefused::Unknown.outcome(), "a Box's ask for a grant was refused");
        return Ok(Err(AskRefused::Unknown));
    };

    let answer = ask_for(&record, repository, permissions).await?;
    let own = format!("{}/{}", record.owner, record.repo);
    match &answer {
        Ok(granted) => tracing::info!(
            r#box = %record.machine,
            repository = %own,
            asked = %granted.repository,
            permissions = %granted.permissions,
            %client,
            secret = matched.word(),
            outcome = "granted",
            "a Box got a grant"
        ),
        Err(refused) => tracing::info!(
            r#box = %record.machine,
            repository = %own,
            asked = %repository.chars().take(201).collect::<String>().escape_debug(),
            %client,
            secret = matched.word(),
            outcome = refused.outcome(),
            "a Box's ask for a grant was refused"
        ),
    }

    Ok(answer)
}

async fn ask_for(
    record: &BoxRecord,
    repository: &str,
    permissions: &str,
) -> laravel::Result<Result<GrantedToken, AskRefused>> {
    let (launcher, own_id) = match launcher_of(record).await? {
        Ok(found) => found,
        Err(refused) => return Ok(Err(refused.into())),
    };
    if record.launcher_token && BoxTokenMode::now() == BoxTokenMode::Launcher {
        return Ok(Err(AskRefused::LauncherMode));
    }
    let ask = match Ask::parse(repository, permissions) {
        Ok(ask) => ask,
        Err(malformed) => return Ok(Err(AskRefused::Malformed(malformed))),
    };

    let own = record.repository()?;
    let asked = ask.target.repository(own.owner())?;
    match granted(
        record,
        &launcher,
        BoxRepository { id: own_id, name: &own },
        &asked,
        &ask,
    )
    .await
    {
        Ok(answer) => Ok(answer),
        Err(error) => {
            tracing::warn!(r#box = %record.machine, %error, "GitHub could not be asked for a Box's grant");
            Ok(Err(AskRefused::GitHubFailed(asked)))
        }
    }
}

struct Target {
    id: u64,
    repository: Repository,
    reader: Option<RepositoryReader>,
}

async fn granted(
    record: &BoxRecord,
    launcher: &User,
    own: BoxRepository<'_>,
    asked: &Repository,
    ask: &Ask,
) -> laravel::Result<Result<GrantedToken, AskRefused>> {
    let Some(target) = target(asked, own).await? else {
        return Ok(Err(AskRefused::NoRepository(asked.clone())));
    };
    if target.id != own.id && record.audience() != Audience::LauncherAlone {
        return Ok(Err(AskRefused::SharedBox {
            own: own.name.clone(),
            target: target.repository,
        }));
    }
    if let Err(refused) = approval(own, launcher, &target, asked, ask).await? {
        return Ok(Err(refused));
    }

    let wanted = ask.permissions.with_implied();
    let needs = match wanted.highest() {
        Some(Level::Write) => BoxAccess::Write,
        _ => BoxAccess::Read,
    };
    let theirs = match &target.reader {
        None => github::simulated_access(&launcher.login, &target.repository).await?,
        Some(reader) => github_app::launcher_may(reader, &target.repository, launcher).await?,
    };
    if !github_app::admits(needs, theirs) {
        return Ok(Err(AskRefused::LauncherCannot {
            login: launcher.login.clone(),
            target: target.repository,
            needs: wanted.highest().unwrap_or(Level::Read),
        }));
    }

    if target.reader.is_none() {
        return Ok(Ok(github_app::simulated_grant_token(&target.repository, &wanted)));
    }
    let minted = github_app::grant_token(
        BoxRepository {
            id: target.id,
            name: &target.repository,
        },
        &wanted,
    )
    .await?;

    Ok(minted.map_err(|refused| app_refused(refused, &target.repository)))
}

fn app_refused(refused: BoxTokenRefused, repository: &Repository) -> AskRefused {
    match refused {
        BoxTokenRefused::Unavailable(AppUnavailable::NotInstalled(_)) => AskRefused::NotInstalled(repository.clone()),
        refused => AskRefused::Token(refused),
    }
}

async fn target(asked: &Repository, own: BoxRepository<'_>) -> laravel::Result<Option<Target>> {
    if github::is_simulated() {
        let id = if asked.to_string().eq_ignore_ascii_case(&own.name.to_string()) {
            own.id
        } else {
            github::simulated_repository_id(asked)
        };
        return Ok(Some(Target {
            id,
            repository: asked.clone(),
            reader: None,
        }));
    }

    let Some(reader) = github_app::repository_reader(asked.owner()).await? else {
        return Ok(None);
    };
    let Named::Repository(resolved) = reader.named(asked).await? else {
        return Ok(None);
    };

    Ok(Some(Target {
        id: resolved.id(),
        repository: resolved.repository().clone(),
        reader: Some(reader),
    }))
}

async fn approval(
    own: BoxRepository<'_>,
    launcher: &User,
    target: &Target,
    asked: &Repository,
    ask: &Ask,
) -> laravel::Result<Result<Approval, AskRefused>> {
    let text = if target.reader.is_none() {
        github::simulated_kitchen_setup(&launcher.login).await?
    } else {
        match github_app::default_branch_setup(own).await? {
            Ok(text) => text,
            Err(refused) => return Ok(Err(app_refused(refused, own.name))),
        }
    };
    let setup = match text.as_deref().map(KitchenSetup::parse) {
        None => KitchenSetup::default(),
        Some(Ok(read)) => read.setup,
        Some(Err(refused)) => {
            return Ok(Err(AskRefused::Unreadable {
                own: own.name.clone(),
                reason: refused.reason().to_owned(),
            }));
        }
    };

    let wanted = ask.permissions.with_implied();
    let mut readers = Readers::default();
    for grant in setup
        .grants
        .iter()
        .filter(|grant| grant.permissions.with_implied().covers(&wanted))
    {
        let named = grant.target.repository(own.name.owner())?;
        if leads_to(&named, target, asked, &mut readers).await? {
            return Ok(Ok(Approval::DefaultBranch));
        }
    }

    Ok(Err(AskRefused::NotApproved {
        own: own.name.clone(),
        target: target.repository.clone(),
        permissions: ask.permissions.clone(),
        entry: ask.entry(own.name.owner(), &target.repository),
    }))
}

#[derive(Default)]
struct Readers(Vec<(String, Option<RepositoryReader>)>);

async fn leads_to(
    named: &Repository,
    target: &Target,
    asked: &Repository,
    readers: &mut Readers,
) -> laravel::Result<bool> {
    let same_name = |one: &Repository| one.to_string().eq_ignore_ascii_case(&named.to_string());
    if same_name(asked) || same_name(&target.repository) {
        return Ok(true);
    }
    let Some(own_reader) = &target.reader else {
        return Ok(false);
    };
    let owner = named.owner().to_ascii_lowercase();
    let reader = if owner == target.repository.owner().to_ascii_lowercase() {
        Some(own_reader)
    } else {
        if !readers.0.iter().any(|(known, _)| *known == owner) {
            let reader = github_app::repository_reader(&owner).await?;
            readers.0.push((owner.clone(), reader));
        }
        readers
            .0
            .iter()
            .find(|(known, _)| *known == owner)
            .and_then(|(_, reader)| reader.as_ref())
    };
    let Some(reader) = reader else {
        return Ok(false);
    };

    Ok(matches!(reader.named(named).await?, Named::Repository(resolved) if resolved.id() == target.id))
}
