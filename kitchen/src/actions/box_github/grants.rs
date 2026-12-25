//! A Box's ask for a grant (#435): one more token, for one repository, with permissions from
//! the grantable registry (`github_app::GrantPermissions`), beside the Box's main token.
//! `POST /api/github-token/grants` with the Box's renewal secret, the repository and the
//! permissions.

use std::net::IpAddr;

use laravel::prelude::StatusCode;

use super::{NoLauncher, by_secret, launcher_of};
use crate::actions::boxes::Audience;
use crate::actions::github::{Repository, ResolvedRepository};
use crate::actions::github_app::{
    self, AppUnavailable, BoxAccess, BoxRepository, BoxTokenRefused, DefaultBranchSetup, GrantPermissions, GrantSource,
    GrantedToken,
};
use crate::actions::kitchen_py::python_repr;
use crate::actions::launch::{GrantTarget, KitchenSetup};
use crate::actions::membership;
use crate::config::box_token::BoxTokenMode;
use crate::models::{BoxRecord, User};

#[derive(Debug, Clone)]
struct Ask {
    target: GrantTarget,
    permissions: GrantPermissions,
}

impl Ask {
    fn parse(repository: &str, permissions: &str) -> Result<Self, String> {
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
        let permissions: Vec<String> = self.permissions.words().map(|word| format!("\"{word}\"")).collect();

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
    #[error(
        "{own} approves no grant until a ruleset on its default branch {branch} requires a pull request with at least one approving review that a later push does not keep (stale approvals dismissed, or approval of the last push required) before its kitchen-setup.toml can change; classic branch protection does not count, because the Kitchen's GitHub App cannot read it."
    )]
    Unreviewed { own: Repository, branch: String },
    #[error("The kitchen-setup.toml on the default branch of {own} is refused, so it approves no grant: {reason}")]
    Unreadable { own: Repository, reason: String },
    #[error(
        "{login} cannot {} {target} on GitHub now, so the Box they launched gets no grant there.",
        match .needs { BoxAccess::Read => "read", BoxAccess::Write => "write to" }
    )]
    LauncherCannot {
        login: String,
        target: Repository,
        needs: BoxAccess,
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
    fn is_for_now(&self) -> bool {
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
            Self::Unreviewed { .. } => "default branch not reviewed",
            Self::Unreadable { .. } => "kitchen-setup.toml refused",
            Self::LauncherCannot { .. } => "launcher has no access",
            Self::NotInstalled(_) => "not installed",
            Self::GitHubFailed(_) => "GitHub failed",
            Self::Token(_) => "App cannot mint",
        }
    }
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
    let (owner, repo) = record.owner_and_repo()?;
    let own = format!("{owner}/{repo}");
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

    // A Box for a link holds no renewal secret, so none leads here.
    let Some(own) = record.target()?.repository().cloned() else {
        return Ok(Err(AskRefused::Unknown));
    };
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

async fn granted(
    record: &BoxRecord,
    launcher: &User,
    own: BoxRepository<'_>,
    asked: &Repository,
    ask: &Ask,
) -> laravel::Result<Result<GrantedToken, AskRefused>> {
    let mut github = GrantSource::new(launcher).await?;
    let Some(target) = github.resolve(asked).await? else {
        return Ok(Err(AskRefused::NoRepository(asked.clone())));
    };
    if target.id() != own.id && record.audience() != Audience::LauncherAlone {
        return Ok(Err(AskRefused::SharedBox {
            own: own.name.clone(),
            target: target.repository().clone(),
        }));
    }
    let wanted = ask.permissions.with_implied();
    if let Err(refused) = approval(&mut github, own, &target, asked, ask, &wanted).await? {
        return Ok(Err(refused));
    }

    let needs = wanted.highest().unwrap_or(BoxAccess::Read);
    let theirs = github.launcher_access(target.repository(), launcher).await?;
    if !github_app::admits(needs, theirs) {
        return Ok(Err(AskRefused::LauncherCannot {
            login: launcher.login.clone(),
            target: target.repository().clone(),
            needs,
        }));
    }

    // A grant for the Box's own repository replaces its main token there for git and gh, so it
    // may do at least what that token does.
    let minting = match BoxAccess::of(theirs) {
        Some(access) if target.id() == own.id => wanted.and(&GrantPermissions::of_box(access)),
        _ => wanted,
    };
    let minted = github
        .mint(
            BoxRepository {
                id: target.id(),
                name: target.repository(),
            },
            &minting,
        )
        .await?;

    Ok(minted.map_err(|refused| app_refused(refused, target.repository())))
}

fn app_refused(refused: BoxTokenRefused, repository: &Repository) -> AskRefused {
    match refused {
        BoxTokenRefused::Unavailable(AppUnavailable::NotInstalled { .. }) => {
            AskRefused::NotInstalled(repository.clone())
        }
        refused => AskRefused::Token(refused),
    }
}

/// Whether the ask is approved: by a `[[github.grants]]` entry on the default branch of the
/// Box's repository that leads to the same repository id and covers `wanted`.
async fn approval(
    github: &mut GrantSource,
    own: BoxRepository<'_>,
    target: &ResolvedRepository,
    asked: &Repository,
    ask: &Ask,
    wanted: &GrantPermissions,
) -> laravel::Result<Result<(), AskRefused>> {
    let text = match github.default_branch_setup(own).await? {
        Ok(DefaultBranchSetup::Reviewed(text)) => text,
        Ok(DefaultBranchSetup::Unreviewed { branch }) => {
            return Ok(Err(AskRefused::Unreviewed {
                own: own.name.clone(),
                branch,
            }));
        }
        Err(refused) => return Ok(Err(app_refused(refused, own.name))),
    };
    let setup = match text.as_deref().map(KitchenSetup::parse_branch) {
        None => KitchenSetup::default(),
        Some(Ok(read)) => read.setup,
        Some(Err(refused)) => {
            return Ok(Err(AskRefused::Unreadable {
                own: own.name.clone(),
                reason: refused.reason().to_owned(),
            }));
        }
    };

    for grant in setup
        .grants
        .iter()
        .filter(|grant| grant.permissions.with_implied().covers(wanted))
    {
        let named = grant.target.repository(own.name.owner())?;
        if named.same_as(asked) || named.same_as(target.repository()) {
            return Ok(Ok(()));
        }
        if github
            .resolve(&named)
            .await?
            .is_some_and(|found| found.id() == target.id())
        {
            return Ok(Ok(()));
        }
    }

    Ok(Err(AskRefused::NotApproved {
        own: own.name.clone(),
        target: target.repository().clone(),
        permissions: ask.permissions.clone(),
        entry: ask.entry(own.name.owner(), target.repository()),
    }))
}
