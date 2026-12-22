use laravel::auth::social::Token;
use laravel::crypt;
use laravel::model::{create, update};

use super::run::UNREADABLE_VALUE;
use super::{BoxName, FirstThread, InvalidBoxName, LaunchTarget, TargetKind};
use crate::actions::github::Repository;
use crate::actions::jobs::{self, End, Start};
use crate::actions::{github, github_app, owners, redact};
use crate::config::admission::Admission;
use crate::config::box_token::BoxTokenMode;
use crate::jobs::LaunchBox;
use crate::models::{AccountType, BoxRecord, Job, JobKind, User};

/// A Launch Target a person may launch, with what GitHub says about it.
#[derive(Debug, Clone)]
pub struct Checked {
    pub target: LaunchTarget,
    pub title: Option<String>,
    pub branch: String,
    pub name: BoxName,
}

/// Why a person may not launch a target.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// Another organization's repository, or one the person cannot read. Answered like a page
    /// that does not exist, so the Kitchen does not say which repositories there are.
    #[error("not found")]
    NotFound,
    #[error("{0} does not exist on GitHub.")]
    Missing(LaunchTarget),
    /// The issue number is a pull request's. GitHub numbers both together; the pull request's
    /// own page launches its Box.
    #[error("This number is a pull request: {0}.")]
    IsPullRequest(LaunchTarget),
    #[error(
        "{0} is from a fork. A Box can push only to a branch of the repository itself, so the Kitchen launches no Box for it."
    )]
    Fork(LaunchTarget),
    #[error("{0}. Launch from a repository with a shorter name.")]
    Name(#[from] InvalidBoxName),
    /// The Kitchen signs people in with a client given at deploy and has no GitHub App of its
    /// own. A Box gets its GitHub token from the App and never a person's, so nothing launches.
    #[error(
        "This Kitchen has no GitHub App of its own, so it cannot give a Box a GitHub token and launches none. A Kitchen admin sets the App up at {0}."
    )]
    NoApp(String),
    /// The stored App's secrets cannot be decrypted, so the Kitchen cannot tell whether it can
    /// give a Box a token. A Launch that got as far as its job stops with the same words.
    #[error("{}", UNREADABLE_VALUE)]
    Unreadable,
    #[error(
        "The Box name {0} is taken by another Box. A Box name keeps only letters, digits and dashes, so two targets can come to the same one."
    )]
    Taken(BoxName),
    /// `app` mode under `network` admission: the Kitchen's App is on no account of the
    /// repository's owner, so no Box there gets a token (#407). The person can read the
    /// repository, so saying so leaks nothing.
    #[error("{0}")]
    NotInstalled(AppMissing),
}

/// The repository's owner, which lacks the Kitchen's App, and where it is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMissing {
    pub repository: Repository,
    /// What GitHub says the owner is; `None` when it does not say.
    pub account: Option<AccountType>,
    /// Whether the owner is the person's own account.
    pub yours: bool,
    pub install_url: String,
}

impl std::fmt::Display for AppMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let owner = self.repository.owner();
        let url = &self.install_url;
        write!(
            f,
            "The Kitchen's GitHub App is not installed on {owner}, so a Box for {} cannot get a GitHub token. ",
            self.repository
        )?;
        match (self.account, self.yours) {
            (Some(AccountType::User), true) => write!(f, "Install it on your account at {url}, then launch again."),
            (Some(AccountType::User), false) => write!(
                f,
                "{owner} is a personal account: {owner} installs it at {url}, then you launch again."
            ),
            (Some(AccountType::Organization), _) => write!(
                f,
                "An owner of the organization {owner} installs it at {url}, or approves the request you send from there; then launch again."
            ),
            (None, _) => write!(f, "An owner of {owner} installs it at {url}, then you launch again."),
        }
    }
}

/// Everything that must hold before a Machine is created: the Kitchen can give a Box a token,
/// which is asked first and of nobody but the Kitchen, the Kitchen launches for the repository's
/// owner ([`owners::admits`]), the person can read it, the issue or pull request exists, a pull
/// request's head branch is in the repository itself, and the Box's name fits.
pub async fn check(token: &Token, user: &User, target: LaunchTarget) -> laravel::Result<Result<Checked, Refusal>> {
    let serves_boxes = match github_app::serves_boxes().await {
        Err(error) if redact::undecryptable(&error) => return Ok(Err(Refusal::Unreadable)),
        answered => answered?,
    };
    if !serves_boxes {
        return Ok(Err(Refusal::NoApp(laravel::url::to("/setup/github-app"))));
    }
    if !owners::admits(target.repository.owner()) {
        return Ok(Err(Refusal::NotFound));
    }
    if !github::can_read(token, &target.repository).await? {
        return Ok(Err(Refusal::NotFound));
    }
    // A launcher-mode Box reads with its launcher's own token where the App is not installed. An
    // `organization` Kitchen keeps its Launch as it was: its one owner's App is its admin's setup.
    if BoxTokenMode::now().is_app()
        && Admission::now() == Admission::Network
        && let Some(missing) = app_missing(token, user, &target.repository).await?
    {
        return Ok(Err(Refusal::NotInstalled(missing)));
    }

    let repository = &target.repository;
    let (title, branch) = match target.kind {
        TargetKind::Repository => {
            let Some(branch) = github::default_branch(token, repository).await? else {
                return Ok(Err(Refusal::NotFound));
            };
            (None, branch)
        }
        TargetKind::Issue(number) => {
            let Some(issue) = github::issue(token, repository, number).await? else {
                return Ok(Err(Refusal::Missing(target)));
            };
            if issue.is_pull_request {
                let pull = LaunchTarget {
                    repository: repository.clone(),
                    kind: TargetKind::PullRequest(number),
                };
                return Ok(Err(Refusal::IsPullRequest(pull)));
            }
            (Some(issue.title), format!("issues/{number}"))
        }
        TargetKind::PullRequest(number) => {
            let Some(pull) = github::pull_request(token, repository, number).await? else {
                return Ok(Err(Refusal::Missing(target)));
            };
            if pull.from_fork {
                return Ok(Err(Refusal::Fork(target)));
            }
            (Some(pull.title), pull.head_branch)
        }
    };
    let name = match box_name(&user.login, &target) {
        Ok(name) => name,
        Err(error) => return Ok(Err(error.into())),
    };

    // Two logins and repositories can come to one name (`a` with `b-c`, `a-b` with `c`). The
    // name is the Machine, so the second would get into the first one's Box. The refusal does
    // not say whose Box or for what: that may be a repository this person cannot read.
    if let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(name.as_str())).await? {
        let same_target = record.target()?.to_string().eq_ignore_ascii_case(&target.to_string());
        if record.user_id != user.id || !same_target {
            return Ok(Err(Refusal::Taken(name)));
        }
    }

    Ok(Ok(Checked {
        target,
        title,
        branch,
        name,
    }))
}

/// `Some` when no installation of the App that is not suspended is on the repository's owner,
/// by the records and then GitHub once, as a Box's token is minted. Simulated GitHub's App is
/// on every owner its person was not told is `uninstalled`. A lookup that fails refuses nothing:
/// the job meets the same missing installation and stops with the same link.
async fn app_missing(token: &Token, user: &User, repository: &Repository) -> laravel::Result<Option<AppMissing>> {
    let owner = repository.owner();
    let installed = match github::simulated_app_installed(token, repository)? {
        Some(installed) => installed,
        None => github_app::installed_on_account(owner).await.unwrap_or_else(|error| {
            tracing::warn!(%owner, %error, "the Kitchen could not tell whether its GitHub App is installed on an owner");
            true
        }),
    };
    if installed {
        return Ok(None);
    }
    let Some(install_url) = github_app::install_link().await? else {
        return Ok(None);
    };

    Ok(Some(AppMissing {
        repository: repository.clone(),
        account: github::account_type(token, owner).await?,
        yours: owner.eq_ignore_ascii_case(&user.login),
        install_url,
    }))
}

/// The Box name of `login`'s Box for `target` on this Kitchen: [`BoxName::of`] with
/// [`owners::default_owner`] as the default owner. Every name a Launch or a lookup uses comes from here.
pub fn box_name(login: &str, target: &LaunchTarget) -> Result<BoxName, InvalidBoxName> {
    BoxName::of(login, target, Some(&owners::default_owner()))
}

pub enum Started {
    Launched(Job),
    /// The Box has an unfinished job; nothing was started.
    Busy(Job),
}

/// Starts the Launch of a checked target: claims the Box, records it, and queues the work with
/// the launcher's GitHub token. The job reads GitHub with it and the Box never gets it; the caller must not
/// keep using it.
pub async fn start(
    user: &User,
    token: &Token,
    checked: &Checked,
    thread: Option<FirstThread>,
    link_to_hub: Option<bool>,
    update_t3: bool,
) -> laravel::Result<Started> {
    let repository = &checked.target.repository;
    let mut job = match jobs::start(
        JobKind::Launch,
        &checked.name,
        repository.owner(),
        repository.name(),
        user,
    )
    .await?
    {
        Start::Started(job) => job,
        Start::Busy(job) => return Ok(Started::Busy(job)),
    };

    let queued = async {
        let record = record(user, checked).await?;
        // A first launch claims the Box before its record exists.
        if job.box_id.is_none() {
            update!(job { box_id: record.id }).await?;
        }
        // The queue's table is at rest, so the token is encrypted in the payload.
        LaunchBox {
            job: job.clone(),
            token: crypt::encrypt(token)?,
            thread,
            link_to_hub,
            update_t3: Some(update_t3),
        }
        .dispatch()
        .await?;

        laravel::Result::Ok(())
    }
    .await;
    if let Err(error) = queued {
        jobs::end(&job, End::failed(None, "The Kitchen could not queue the launch.")).await?;
        return Err(error);
    }

    Ok(Started::Launched(job))
}

/// The Box's record. `check` has made sure that an existing one is this person's, for this target.
async fn record(user: &User, checked: &Checked) -> laravel::Result<BoxRecord> {
    let target = &checked.target;
    if let Some(mut record) = BoxRecord::first_where(BoxRecord::machine.eq(checked.name.as_str())).await? {
        update!(record {
            branch: &checked.branch,
            title: &checked.title,
            launched_at: laravel::now(),
        })
        .await?;
        return Ok(record);
    }

    create!(BoxRecord {
        machine: checked.name.as_str(),
        user_id: user.id,
        owner: target.repository.owner(),
        repo: target.repository.name(),
        kind: target.kind_word(),
        number: target.number(),
        branch: &checked.branch,
        title: &checked.title,
        launched_at: laravel::now(),
    })
    .await
}
