use laravel::auth::social::Token;
use laravel::model::{create, update};
use laravel::{crypt, db};

use super::run::UNREADABLE_VALUE;
use super::{BoxName, FirstThread, InvalidBoxName, LaunchTarget, TargetKind};
use crate::actions::github::Repository;
use crate::actions::jobs::{self, End, Start};
use crate::actions::{github, github_app, owners, redact};
use crate::config::admission::Admission;
use crate::config::box_token::BoxTokenMode;
use crate::jobs::LaunchBox;
use crate::models::{AccountType, BoxRecord, Job, JobKind, User};

/// A Launch Target a person may launch, with what GitHub says about it and the Box it is for.
#[derive(Debug, Clone)]
pub struct Checked {
    pub target: LaunchTarget,
    pub title: Option<String>,
    pub branch: String,
    pub name: BoxName,
    pub picked: Picked,
}

impl Checked {
    /// Whether the Box is the one the person's earlier request with the same key made.
    pub fn by_request(&self) -> bool {
        self.picked == Picked::Existing { by_request: true }
    }
}

/// Which of the person's Boxes for a target a Launch is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    /// The first Box, named after the target alone: what a launch that asks for nothing more is.
    First,
    /// A Box the person has for the target, by its name: a list row's Launch again.
    Named(BoxName),
    /// Another Box (#547). With a key, the Box a request with that key made, if there is one.
    Another(Option<RequestKey>),
}

/// The Box `check` found a Launch to be for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked {
    /// The first Box, `name`, whether it exists or not.
    First,
    /// A Box the person has: by its name, or as the one their request key made.
    Existing { by_request: bool },
    /// Another Box, number `instance` and free when it was checked. `start` claims it, and takes
    /// the next free number when another launch claimed this one meanwhile.
    Another {
        first: BoxName,
        instance: u32,
        request: Option<RequestKey>,
    },
}

/// A key a client chose for one request for another Box. The same person, target and key find
/// the Box that request made, so a retry starts no second one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestKey(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("A request ID is 1 to 128 letters, digits, dots, dashes, underscores or colons.")]
pub struct InvalidRequestKey;

impl std::str::FromStr for RequestKey {
    type Err = InvalidRequestKey;

    fn from_str(key: &str) -> Result<Self, Self::Err> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':');
        if key.is_empty() || key.len() > 128 || !key.chars().all(allowed) {
            return Err(InvalidRequestKey);
        }

        Ok(Self(key.to_owned()))
    }
}

impl RequestKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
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
    #[error("You have no Box {0} for {1}.")]
    NotYourBox(BoxName, LaunchTarget),
    #[error("This request ID made a Box for another target. Use a new request ID for {0}.")]
    RequestElsewhere(LaunchTarget),
    #[error(
        "Another Box for {target} would be named {name}, longer than the 63 characters a Machine name holds, so the Kitchen launches no other Box for it."
    )]
    NoRoomForAnother { target: LaunchTarget, name: String },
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
/// request's head branch is in the repository itself, and the Box's name fits. Then which of the
/// person's Boxes for the target it is ([`Which`]).
pub async fn check(
    token: &Token,
    user: &User,
    target: LaunchTarget,
    which: &Which,
) -> laravel::Result<Result<Checked, Refusal>> {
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
    if let Which::Named(name) = which {
        let record =
            BoxRecord::first_where(BoxRecord::machine.eq(name.as_str()) & BoxRecord::user_id.eq(user.id)).await?;
        return Ok(match record {
            Some(record) if same_target(&record, &target)? => Ok(Checked {
                branch: kept_branch(&record, &target, branch),
                name: name.clone(),
                picked: Picked::Existing { by_request: false },
                target,
                title,
            }),
            _ => Err(Refusal::NotYourBox(name.clone(), target)),
        });
    }
    if let Which::Another(Some(key)) = which
        && let Some(record) = by_request(user, key).await?
    {
        if !same_target(&record, &target)? {
            return Ok(Err(Refusal::RequestElsewhere(target)));
        }
        return Ok(Ok(Checked {
            branch: kept_branch(&record, &target, branch),
            name: record.name()?,
            picked: Picked::Existing { by_request: true },
            target,
            title,
        }));
    }

    let name = match box_name(&user.login, &target) {
        Ok(name) => name,
        Err(error) => return Ok(Err(error.into())),
    };

    // Two logins and repositories can come to one name (`a` with `b-c`, `a-b` with `c`). The
    // name is the Machine, so the second would get into the first one's Box. The refusal does
    // not say whose Box or for what: that may be a repository this person cannot read.
    if let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(name.as_str())).await?
        && (record.user_id != user.id || !same_target(&record, &target)?)
    {
        return Ok(Err(Refusal::Taken(name)));
    }

    let Which::Another(request) = which else {
        return Ok(Ok(Checked {
            target,
            title,
            branch,
            name,
            picked: Picked::First,
        }));
    };
    let (another, instance) = match free(&name, &target, 2).await? {
        Ok(found) => found,
        Err(refusal) => return Ok(Err(refusal)),
    };

    Ok(Ok(Checked {
        branch: target.instance_branch(instance).unwrap_or(branch),
        name: another,
        picked: Picked::Another {
            first: name,
            instance,
            request: request.clone(),
        },
        target,
        title,
    }))
}

fn same_target(record: &BoxRecord, target: &LaunchTarget) -> laravel::Result<bool> {
    Ok(record.target()?.to_string().eq_ignore_ascii_case(&target.to_string()))
}

/// The branch a Launch of a Box the person has works on: another Box of an issue or a pull request
/// keeps the branch of its own it was made with, and any other Box takes what `check` found.
fn kept_branch(record: &BoxRecord, target: &LaunchTarget, checked: String) -> String {
    match (record.instance, target.kind) {
        (Some(_), TargetKind::Issue(_) | TargetKind::PullRequest(_)) => record.branch.clone(),
        _ => checked,
    }
}

/// The person's Box that a request with this key made.
async fn by_request(user: &User, key: &RequestKey) -> laravel::Result<Option<BoxRecord>> {
    BoxRecord::first_where(BoxRecord::user_id.eq(user.id) & BoxRecord::launch_request.eq(key.as_str())).await
}

/// The lowest Box number from `from` on whose name has no Box and no unfinished job, with the name.
async fn free(first: &BoxName, target: &LaunchTarget, from: u32) -> laravel::Result<Result<(BoxName, u32), Refusal>> {
    for instance in from.. {
        let Ok(name) = first.instance(instance) else {
            return Ok(Err(Refusal::NoRoomForAnother {
                target: target.clone(),
                name: format!("{first}-i{instance}"),
            }));
        };
        let recorded = BoxRecord::query()
            .filter(BoxRecord::machine.eq(name.as_str()))
            .exists()
            .await?;
        if !recorded && jobs::unfinished(name.as_str()).await?.is_none() {
            return Ok(Ok((name, instance)));
        }
    }
    unreachable!("a Box name runs out of its 63 characters before the numbers run out")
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
    /// `new_box`: this Launch made the Box's record. Otherwise it brings a Box up to date.
    Launched { job: Job, new_box: bool },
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
    // Another Box is claimed by its record, whose name is unique, before its job: two requests
    // for another Box at once then never come to one Box.
    let claimed = match &checked.picked {
        Picked::Another {
            first,
            instance,
            request,
        } => Some(claim(user, checked, first, *instance, request.as_ref()).await?),
        Picked::First | Picked::Existing { .. } => None,
    };
    let name = match &claimed {
        Some((record, _)) => record.name()?,
        None => checked.name.clone(),
    };
    let repository = &checked.target.repository;
    let mut job = match jobs::start(JobKind::Launch, &name, repository.owner(), repository.name(), user).await? {
        Start::Started(job) => job,
        Start::Busy(job) => return Ok(Started::Busy(job)),
    };

    let queued = async {
        let (record, new_box) = match claimed {
            Some((record, true)) => (record, true),
            _ => record(user, checked, &name).await?,
        };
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

        laravel::Result::Ok(new_box)
    }
    .await;
    match queued {
        Ok(new_box) => Ok(Started::Launched { job, new_box }),
        Err(error) => {
            jobs::end(&job, End::failed(None, "The Kitchen could not queue the launch.")).await?;
            Err(error)
        }
    }
}

/// Records another Box under the free name `check` found, or the next free one when another
/// launch took it meanwhile. `true` when this call made the record; `false` when a request with
/// the same key made it meanwhile.
async fn claim(
    user: &User,
    checked: &Checked,
    first: &BoxName,
    mut instance: u32,
    request: Option<&RequestKey>,
) -> laravel::Result<(BoxRecord, bool)> {
    let target = &checked.target;
    let mut name = checked.name.clone();
    let mut branch = checked.branch.clone();
    for _ in 0..5 {
        let created = create!(BoxRecord {
            machine: name.as_str(),
            user_id: user.id,
            owner: target.repository.owner(),
            repo: target.repository.name(),
            kind: target.kind_word(),
            number: target.number(),
            branch: &branch,
            title: &checked.title,
            launched_at: laravel::now(),
            instance: instance,
            launch_request: request.map(RequestKey::as_str),
        })
        .await;
        match created {
            Ok(record) => return Ok((record, true)),
            Err(error) if db::is_unique_violation(&error) => {
                if let Some(key) = request
                    && let Some(record) = by_request(user, key).await?
                {
                    if !same_target(&record, target)? {
                        return Err(laravel::abort_with(
                            422,
                            Refusal::RequestElsewhere(target.clone()).to_string(),
                        ));
                    }
                    return Ok((record, false));
                }
                (name, instance) = free(first, target, instance + 1)
                    .await?
                    .map_err(|refusal| laravel::abort_with(422, refusal.to_string()))?;
                branch = target.instance_branch(instance).unwrap_or(branch);
            }
            Err(error) => return Err(error),
        }
    }

    Err(laravel::abort_with(
        409,
        "Other launches took each free Box name meanwhile. Try again.",
    ))
}

/// The Box's record, and whether this call made it. `check` has made sure that an existing one is
/// this person's, for this target.
async fn record(user: &User, checked: &Checked, name: &BoxName) -> laravel::Result<(BoxRecord, bool)> {
    let target = &checked.target;
    if let Some(mut record) = BoxRecord::first_where(BoxRecord::machine.eq(name.as_str())).await? {
        update!(record {
            branch: &checked.branch,
            title: &checked.title,
            launched_at: laravel::now(),
        })
        .await?;
        return Ok((record, false));
    }

    let record = create!(BoxRecord {
        machine: name.as_str(),
        user_id: user.id,
        owner: target.repository.owner(),
        repo: target.repository.name(),
        kind: target.kind_word(),
        number: target.number(),
        branch: &checked.branch,
        title: &checked.title,
        launched_at: laravel::now(),
    })
    .await?;
    Ok((record, true))
}
