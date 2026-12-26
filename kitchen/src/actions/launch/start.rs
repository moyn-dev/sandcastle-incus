use laravel::auth::social::Token;
use laravel::crypt;
use laravel::model::{create, update};

use super::another::{self, Claimed, InvalidRequestKey, RequestKey};
use super::run::UNREADABLE_VALUE;
use super::{BoxName, FirstThread, InvalidBoxName, LaunchTarget, TargetKind};
use crate::actions::boxes::Audience;
use crate::actions::github::Repository;
use crate::actions::jobs::{self, End, Start};
use crate::actions::workstation_links;
use crate::actions::workstations::LinkChoice;
use crate::actions::{github, github_app, owners, redact};
use crate::config::admission::Admission;
use crate::config::box_token::BoxTokenMode;
use crate::jobs::{LaunchBox, Reconcile};
use crate::models::{AccountType, BoxRecord, Job, JobKind, User, Workstation};

/// A Launch Target a person may launch, with what GitHub says about it and the Box it is for.
#[derive(Debug, Clone)]
pub struct Checked {
    pub target: LaunchTarget,
    pub title: Option<String>,
    pub branch: String,
    pub name: BoxName,
    pub picked: Picked,
}

/// Which of the person's Boxes for a target a Launch is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Which {
    /// The first Box, named after the target alone: what a launch that asks for nothing more is.
    First,
    /// A Box the person has for the target, by its name: a list row's Launch again.
    Named(BoxName),
    /// Another Box (#547). With a key, the Box a request with that key made, if there is one.
    Another(Option<RequestKey>),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidWhich {
    #[error("{0}")]
    Name(#[from] InvalidBoxName),
    #[error("{0}")]
    Key(#[from] InvalidRequestKey),
    #[error("A request ID goes with a request for another Box (new).")]
    KeyWithoutAnother,
    #[error("A Box name and a request for another Box do not go together.")]
    NameWithAnother,
}

impl Which {
    /// What a request asks for: a Box by its name (`machine`), another Box (`another`, with an
    /// optional request key), or the first Box. The web form, `/api/cli/launches` and MCP read it so.
    pub fn parse(machine: Option<&str>, another: bool, request_id: Option<&str>) -> Result<Self, InvalidWhich> {
        match (machine, another, request_id) {
            (Some(_), true, _) => Err(InvalidWhich::NameWithAnother),
            (_, false, Some(_)) => Err(InvalidWhich::KeyWithoutAnother),
            (Some(machine), false, None) => Ok(Self::Named(machine.parse()?)),
            (None, false, None) => Ok(Self::First),
            (None, true, key) => Ok(Self::Another(key.map(str::parse).transpose()?)),
        }
    }
}

/// The Box `check` found a Launch to be for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked {
    /// The first Box, `name`, whether it exists or not.
    First,
    /// A Box the person has, by its name.
    Named,
    /// The Box the person's earlier request with the same key made.
    ByRequest,
    /// Another Box, number `instance` and free when it was checked. `start` claims it, and takes
    /// the next free number when another launch claimed this one meanwhile.
    Another {
        first: BoxName,
        instance: u32,
        request: Option<RequestKey>,
    },
}

/// How the Box a Launch answers with came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// This request made it.
    New,
    /// The person had it.
    Existing,
    /// The person's earlier request with the same key made it.
    ByRequest,
}

/// What a request for a Launch came to, in the words the CLI, MCP and the web all use (#547).
/// `job` is `None` for a Box that is ready; `started` says whether this request started the job.
pub struct Outcome<'a> {
    pub name: &'a str,
    pub job: Option<u64>,
    pub found: Found,
    pub started: bool,
}

impl std::fmt::Display for Outcome<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.name;
        if self.found == Found::ByRequest {
            write!(f, "This request made Box {name} already. ")?;
        }
        match (self.job, self.found, self.started) {
            (None, Found::ByRequest, _) => write!(f, "It is ready, so nothing was launched."),
            (None, _, _) => write!(
                f,
                "Box {name} is ready already, so nothing was launched. Ask for a new Box to get another one."
            ),
            (Some(job), Found::New, _) => write!(f, "Launching the new Box {name}: job {job}."),
            (Some(job), Found::ByRequest, true) => write!(f, "Launching it again: job {job}."),
            (Some(job), Found::ByRequest, false) => write!(f, "It is launching: job {job}. Nothing new was started."),
            (Some(job), Found::Existing, true) => write!(
                f,
                "Launching the existing Box {name} again, which brings it up to date: job {job}."
            ),
            (Some(job), Found::Existing, false) => write!(
                f,
                "Box {name} is launching already: job {job}. Nothing new was started."
            ),
        }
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
    let (name, branch, picked) = match pick(user, &target, which, branch).await? {
        Ok(picked) => picked,
        Err(refusal) => return Ok(Err(refusal)),
    };

    Ok(Ok(Checked {
        target,
        title,
        branch,
        name,
        picked,
    }))
}

/// Which of the person's Boxes for `target` a Launch is for, its name, and the branch it works
/// on: `branch` is what GitHub says the target's is, which another Box replaces with its own.
async fn pick(
    user: &User,
    target: &LaunchTarget,
    which: &Which,
    branch: String,
) -> laravel::Result<Result<(BoxName, String, Picked), Refusal>> {
    let kept = |record: &BoxRecord| -> laravel::Result<String> { Ok(record.own_branch()?.unwrap_or(branch.clone())) };
    match which {
        Which::Named(name) => {
            return Ok(match BoxRecord::of(user, name).await? {
                Some(record) if record.is_for(&target.clone().into())? => {
                    Ok((name.clone(), kept(&record)?, Picked::Named))
                }
                _ => Err(Refusal::NotYourBox(name.clone(), target.clone())),
            });
        }
        Which::Another(Some(key)) => {
            if let Some(record) = BoxRecord::by_request(user, key).await? {
                if !record.is_for(&target.clone().into())? {
                    return Ok(Err(Refusal::RequestElsewhere(target.clone())));
                }
                return Ok(Ok((record.name()?, kept(&record)?, Picked::ByRequest)));
            }
        }
        Which::First | Which::Another(None) => {}
    }

    let first = match box_name(&user.login, target) {
        Ok(name) => name,
        Err(error) => return Ok(Err(error.into())),
    };
    // Two logins and repositories can come to one name (`a` with `b-c`, `a-b` with `c`). The
    // name is the Machine, so the second would get into the first one's Box. The refusal does
    // not say whose Box or for what: that may be a repository this person cannot read.
    if let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(first.as_str())).await?
        && (record.user_id != user.id || !record.is_for(&target.clone().into())?)
    {
        return Ok(Err(Refusal::Taken(first)));
    }

    let Which::Another(request) = which else {
        return Ok(Ok((first, branch, Picked::First)));
    };
    let (name, instance) = match another::free(&first, 2).await? {
        Ok(found) => found,
        Err(name) => {
            return Ok(Err(Refusal::NoRoomForAnother {
                target: target.clone(),
                name,
            }));
        }
    };

    Ok(Ok((
        name.clone(),
        target.another_branch(&name).unwrap_or(branch),
        Picked::Another {
            first,
            instance,
            request: request.clone(),
        },
    )))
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

/// A Launch's job, and how its Box came to be.
pub struct Started {
    pub job: Job,
    pub found: Found,
    /// `false`: the Box had an unfinished job, which is `job`, and nothing was started.
    pub started: bool,
}

impl Started {
    /// What the request came to, in the words every surface uses. The job names the Box: another
    /// Box may have taken the next free name meanwhile.
    pub fn outcome(&self) -> Outcome<'_> {
        Outcome {
            name: &self.job.machine,
            job: Some(self.job.id),
            found: self.found,
            started: self.started,
        }
    }
}

/// Who asked for a Launch: the person, with the Box's Link to (`None` keeps a relaunched Box's
/// and gives a new Box Automatic), or a Workstation's MCP access (ADR-0009, decision 19), whose
/// new Box is that Workstation's in its record's insert and whose job says it started it.
#[derive(Clone, Copy)]
pub enum Via<'a> {
    Person(Option<LinkChoice>),
    Workstation(&'a Workstation),
}

impl Via<'_> {
    /// The choice a Box this Launch creates gets in its insert.
    fn new_box_choice(self) -> LinkChoice {
        match self {
            Self::Person(_) => LinkChoice::Automatic,
            Self::Workstation(workstation) => LinkChoice::Workstation(workstation.workstation_id()),
        }
    }
}

/// Starts the Launch of a checked target: claims the Box, records it, and queues the work with
/// the launcher's GitHub token. The job reads GitHub with it and the Box never gets it; the caller must not
/// keep using it. `link` sets the Box's Link to; `None` keeps a relaunched Box's and gives a new
/// Box Automatic.
pub async fn start(
    user: &User,
    token: &Token,
    checked: &Checked,
    thread: Option<FirstThread>,
    link: Option<LinkChoice>,
    update_t3: bool,
) -> laravel::Result<Result<Started, Refusal>> {
    start_as(user, token, checked, thread, Via::Person(link), update_t3).await
}

/// [`start`] for `via`. A Workstation's caller runs it inside the transaction that counted its
/// Boxes, so the dispatch waits for the commit.
pub async fn start_as(
    user: &User,
    token: &Token,
    checked: &Checked,
    thread: Option<FirstThread>,
    via: Via<'_>,
    update_t3: bool,
) -> laravel::Result<Result<Started, Refusal>> {
    let link = match via {
        Via::Person(link) => link,
        Via::Workstation(_) => None,
    };
    // `check` made sure a Box that exists is the person's, so the person is its launcher.
    if let Some(choice) = link
        && !crate::actions::workstations::may_choose(user.id, choice).await?
    {
        return Err(laravel::abort_with(422, crate::actions::workstations::NOT_YOURS));
    }
    // Another Box is claimed by its record before its job.
    let (claimed, found) = match &checked.picked {
        Picked::Another {
            first,
            instance,
            request,
        } => match another::claim(user, checked, first, *instance, request.as_ref(), via.new_box_choice()).await? {
            Ok(Claimed::Made(record)) => (Some(record), Found::New),
            Ok(Claimed::ByRequest(record)) => (Some(record), Found::ByRequest),
            Err(refusal) => return Ok(Err(refusal)),
        },
        Picked::ByRequest => (None, Found::ByRequest),
        Picked::First | Picked::Named => (None, Found::Existing),
    };
    let name = match &claimed {
        Some(record) => record.name()?,
        None => checked.name.clone(),
    };
    let repository = &checked.target.repository;
    // A first Launch has no record yet; a repository's Box is for its readers until something of
    // the Launch makes it its launcher's alone.
    let mut job = match jobs::start(
        JobKind::Launch,
        &name,
        repository.owner(),
        repository.name(),
        user,
        Audience::Repository,
    )
    .await?
    {
        Start::Started(job) => job,
        Start::Busy(job) => {
            return Ok(Ok(Started {
                job,
                found,
                started: false,
            }));
        }
    };

    let queued = async {
        let (record, found) = match claimed {
            Some(record) if found == Found::New => (record, found),
            _ => match record(user, checked, &name, via.new_box_choice()).await? {
                (record, true) => (record, Found::New),
                (record, false) => (record, found),
            },
        };
        // A first launch claims the Box before its record exists.
        if job.box_id.is_none() {
            update!(job { box_id: record.id }).await?;
        }
        if let Via::Workstation(workstation) = via {
            update!(job {
                via_workstation: true,
                workstation_id: Some(workstation.id),
            })
            .await?;
        }
        // A new Box starts on Automatic, the column's default. A link never runs here (decision
        // 14), but a changed choice queues the Box's reconcile, as the card's does (decision 15).
        if let Some(link) = link
            && record.link_to() != link
        {
            let (stored, workstation) = link.columns();
            let mut record = record;
            update!(record {
                link_choice: stored,
                link_workstation_id: workstation,
            })
            .await?;
            workstation_links::reconcile_later(Reconcile::Box(record.id)).await;
        }
        // The queue's table is at rest, so the token is encrypted in the payload.
        LaunchBox {
            job: job.clone(),
            token: crypt::encrypt(token)?,
            thread,
            update_t3: Some(update_t3),
        }
        .dispatch()
        .await?;

        laravel::Result::Ok(found)
    }
    .await;
    match queued {
        Ok(found) => Ok(Ok(Started {
            job,
            found,
            started: true,
        })),
        Err(error) => {
            jobs::end(&job, End::failed(None, "The Kitchen could not queue the launch.")).await?;
            Err(error)
        }
    }
}

/// The Box's record, and whether this call made it. `check` has made sure that an existing one is
/// this person's, for this target.
async fn record(
    user: &User,
    checked: &Checked,
    name: &BoxName,
    choice: LinkChoice,
) -> laravel::Result<(BoxRecord, bool)> {
    if let Some(mut record) = BoxRecord::first_where(BoxRecord::machine.eq(name.as_str())).await? {
        // A retry's claim can find the Box its key made under another number than it checked.
        let branch = record.own_branch()?.unwrap_or_else(|| checked.branch.clone());
        update!(record {
            branch: &branch,
            title: &checked.title,
            launched_at: laravel::now(),
        })
        .await?;
        return Ok((record, false));
    }

    Ok((create_record(user, checked, name, None, None, choice).await?, true))
}

/// Creates the record of Box `name` for the checked target: the first Box (`instance` `None`) or
/// another one, which works on a branch of its own.
pub(super) async fn create_record(
    user: &User,
    checked: &Checked,
    name: &BoxName,
    instance: Option<u32>,
    request: Option<&RequestKey>,
    choice: LinkChoice,
) -> laravel::Result<BoxRecord> {
    let target = &checked.target;
    let branch = instance
        .and_then(|_| target.another_branch(name))
        .unwrap_or_else(|| checked.branch.clone());
    let (link_choice, link_workstation_id) = choice.columns();
    create!(BoxRecord {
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
        link_choice: link_choice,
        link_workstation_id: link_workstation_id,
    })
    .await
}
