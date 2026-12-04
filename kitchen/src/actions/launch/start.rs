use laravel::auth::social::Token;
use laravel::crypt;
use laravel::model::{create, update};

use super::{BoxName, InvalidBoxName, LaunchTarget, TargetKind};
use crate::actions::github;
use crate::actions::jobs::{self, End, Start};
use crate::config::github::GitHub;
use crate::jobs::LaunchBox;
use crate::models::{BoxRecord, Job, JobKind, User};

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
    #[error("#{0} is a pull request. The Kitchen launches a Box for an issue; pull requests follow.")]
    IsPullRequest(u64),
    #[error("The Kitchen launches a Box for an issue. A Box for a {0} follows.")]
    NotYet(&'static str),
    #[error("{0}. Launch from a repository with a shorter name.")]
    Name(#[from] InvalidBoxName),
    #[error(
        "The Box name {0} is taken by another Box. A Box name keeps only letters, digits and dashes, so two targets can come to the same one."
    )]
    Taken(BoxName),
}

/// Everything that must hold before a Machine is created: the repository is the Launch
/// Project's organization's, the person can read it, the issue exists, and the Box's name fits.
pub async fn check(token: &Token, user: &User, target: LaunchTarget) -> laravel::Result<Result<Checked, Refusal>> {
    let config = laravel::config();
    let org = config.section::<GitHub>().org.as_deref().unwrap_or_default();
    if !target.repository.owner().eq_ignore_ascii_case(org) {
        return Ok(Err(Refusal::NotFound));
    }
    if !github::can_read(token, &target.repository).await? {
        return Ok(Err(Refusal::NotFound));
    }

    let number = match target.kind {
        TargetKind::Issue(number) => number,
        TargetKind::Repository | TargetKind::PullRequest(_) => return Ok(Err(Refusal::NotYet(target.noun()))),
    };
    let Some(issue) = github::issue(token, &target.repository, number).await? else {
        return Ok(Err(Refusal::Missing(target)));
    };
    if issue.is_pull_request {
        return Ok(Err(Refusal::IsPullRequest(number)));
    }
    let name = match BoxName::of(&user.login, &target) {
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
        title: Some(issue.title),
        branch: format!("issues/{number}"),
        name,
    }))
}

pub enum Started {
    Launched(Job),
    /// The Box has an unfinished job; nothing was started.
    Busy(Job),
}

/// Starts the Launch of a checked target: claims the Box, records it, and queues the work with
/// the launcher's GitHub token. The token goes to the Box, so the caller must not keep using it.
pub async fn start(user: &User, token: &Token, checked: &Checked) -> laravel::Result<Started> {
    let repository = &checked.target.repository;
    let job = match jobs::start(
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
        record(user, checked).await?;
        // The queue's table is at rest, so the token is encrypted in the payload.
        LaunchBox {
            job: job.clone(),
            token: crypt::encrypt(token)?,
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
