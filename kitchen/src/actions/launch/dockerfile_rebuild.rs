//! The build jobs of a repository's Dockerfile image (#472), on the queue `bakes`. A Launch that
//! misses the cache alias starts a build (`JobKind::Build`) and waits for it without a queue
//! worker (`image_wait`); a Kitchen admin starts a rebuild (`JobKind::Rebuild`, MVP-C) for when
//! what the recipe fetches moved (a package mirror) while the key did not. Both build the current
//! key's image in fresh builder and verifier Boxes, and move the cache alias only after the new
//! image is verified. A failure leaves the alias on the image before.
//!
//! Both share the repository's job name, so a repository has one build or rebuild at a time, and
//! every Launch that misses meanwhile waits for the one that runs.

use crate::actions::boxes::Audience;
use laravel::auth::social::Token;
use laravel::crypt;
use sha2::{Digest, Sha256};

use super::BoxName;
use super::dockerfile_image::{self, Build};
use super::run::{Failure, Stopped, stop};
use crate::actions::github::{self, Repository, ResolvedRepository};
use crate::actions::job_log::JobLog;
use crate::actions::jobs::{self, Begun, End, Start};
use crate::jobs::RebuildDockerfileImage;
use crate::models::{Job, JobKind, PhaseOutcome, User};

/// The name a repository's build job takes: one per repository at a time. It has no dash, so no
/// Box has it.
pub fn rebuild_machine(repository: &Repository) -> BoxName {
    let digest = Sha256::digest(repository.to_string().to_ascii_lowercase());
    let hex: String = digest[..8].iter().map(|byte| format!("{byte:02x}")).collect();

    format!("rebuild{hex}").parse().expect("rebuild and hex is a Box name")
}

/// Starts a rebuild of the repository's Dockerfile image for `by`, a Kitchen admin, with the
/// GitHub token `token` the job reads the default branch with.
pub async fn start_rebuild(by: &User, token: &Token, repository: &ResolvedRepository) -> laravel::Result<Start> {
    start_job(JobKind::Rebuild, by, token, repository).await
}

/// Starts the build a Launch of `by` missed, or answers the repository's build that runs.
pub(super) async fn start_build(by: &User, token: &Token, repository: &ResolvedRepository) -> laravel::Result<Start> {
    start_job(JobKind::Build, by, token, repository).await
}

async fn start_job(kind: JobKind, by: &User, token: &Token, repository: &ResolvedRepository) -> laravel::Result<Start> {
    let named = repository.repository();
    let name = rebuild_machine(named);
    let started = jobs::start(kind, &name, named.owner(), named.name(), by, Audience::Repository).await?;
    if let Start::Started(job) = &started {
        let queued = RebuildDockerfileImage {
            job: job.clone(),
            token: crypt::encrypt(token.clone())?,
        };
        if let Err(error) = queued.dispatch().await {
            jobs::end(job, End::failed(None, "The Kitchen could not queue the build.")).await?;
            return Err(error);
        }
    }

    Ok(started)
}

/// Runs one attempt of a build job and records how it ended.
pub async fn rebuild(job: Job, token: Token) -> laravel::Result<()> {
    let Some(begun) = jobs::begin(&job).await? else {
        return Ok(());
    };
    // The queue's copy is as old as the dispatch; the image build service's request id counts
    // this attempt's start, which `begin` just noted.
    let job = Job::find_or_fail(job.id).await?;
    let what = if job.kind == JobKind::Rebuild {
        Build::Again
    } else {
        Build::Missing
    };
    let mut log = JobLog::open(&job);
    log.begin(1, if what == Build::Again { "rebuild" } else { "build" })
        .await?;
    if begun == Begun::Again {
        log.say("The Kitchen was interrupted during this build. It runs again from the start; its throwaway Boxes are replaced.")
            .await?;
        dockerfile_image::release_left_by(&job, &mut log).await?;
    }
    match phases(&job, &token, what, &mut log).await {
        Ok(()) => {
            log.end(PhaseOutcome::Done).await?;
            jobs::end(&job, End::done()).await?;
            Ok(())
        }
        Err(Failure::Stopped(Stopped { exit, failure })) => {
            log.say(format!("!! {failure}")).await?;
            log.end(PhaseOutcome::Failed).await?;
            jobs::end(&job, End::failed(exit, failure)).await?;
            Ok(())
        }
        Err(Failure::Error(error)) => {
            log.say(format!("error: {error}")).await?;
            log.end(PhaseOutcome::Failed).await?;
            Err(error)
        }
    }
}

async fn phases(job: &Job, token: &Token, what: Build, log: &mut JobLog) -> Result<(), Failure> {
    let Some(named) = job.repository()? else {
        return stop("The job names no repository.");
    };
    let Some((repository, _)) = github::resolve(token, &named).await? else {
        return stop(format!(
            "GitHub does not show {named} to the token of this build. Nothing was built."
        ));
    };
    let Some(planned) = dockerfile_image::plan(token, &repository, log).await? else {
        return stop(format!(
            "{named} has no [image] on its default branch, so it has no Dockerfile image to build. Nothing was built."
        ));
    };
    let fingerprint = dockerfile_image::build_for_job(job, token, &planned, what, log).await?;
    log.say(format!(
        "Dockerfile image: {}, {} is {fingerprint}; new Boxes boot it, Boxes that exist keep their disk",
        if what == Build::Again { "rebuilt" } else { "built" },
        planned.key.alias()
    ))
    .await?;

    Ok(())
}
