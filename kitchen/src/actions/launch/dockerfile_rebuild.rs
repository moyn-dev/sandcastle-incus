//! An explicit rebuild of a repository's Dockerfile image (#472, MVP-C), for when what the
//! recipe fetches moved (a package mirror) while the key did not. A Kitchen admin starts it; it
//! builds the current key's image again in fresh builder and verifier Boxes, and moves the cache
//! alias only after the new image is verified. A failure leaves the alias on the image before.

use laravel::auth::social::Token;
use laravel::crypt;
use sha2::{Digest, Sha256};

use super::BoxName;
use super::dockerfile_image;
use super::run::{Failure, Stopped, stop};
use crate::actions::github::{self, Repository, ResolvedRepository};
use crate::actions::job_log::JobLog;
use crate::actions::jobs::{self, End, Start};
use crate::jobs::RebuildDockerfileImage;
use crate::models::{Job, JobKind, PhaseOutcome, User};

/// The name a rebuild's job takes for its repository: one per repository at a time. It has no
/// dash, so no Box has it.
pub fn rebuild_machine(repository: &Repository) -> BoxName {
    let digest = Sha256::digest(repository.to_string().to_ascii_lowercase());
    let hex: String = digest[..8].iter().map(|byte| format!("{byte:02x}")).collect();

    format!("rebuild{hex}").parse().expect("rebuild and hex is a Box name")
}

/// Starts a rebuild of the repository's Dockerfile image for `by`, a Kitchen admin, with the
/// GitHub token `token` the job reads the default branch with.
pub async fn start_rebuild(by: &User, token: &Token, repository: &ResolvedRepository) -> laravel::Result<Start> {
    let named = repository.repository();
    let name = rebuild_machine(named);
    let started = jobs::start(JobKind::Rebuild, &name, named.owner(), named.name(), by).await?;
    if let Start::Started(job) = &started {
        let queued = RebuildDockerfileImage {
            job: job.clone(),
            token: crypt::encrypt(token.clone())?,
        };
        if let Err(error) = queued.dispatch().await {
            jobs::end(job, End::failed(None, "The Kitchen could not queue the rebuild.")).await?;
            return Err(error);
        }
    }

    Ok(started)
}

/// Runs one attempt of a rebuild and records how it ended.
pub async fn rebuild(job: Job, token: Token) -> laravel::Result<()> {
    if jobs::begin(&job).await?.is_none() {
        return Ok(());
    }
    let mut log = JobLog::open(&job);
    log.begin(1, "rebuild").await?;
    match phases(&job, &token, &mut log).await {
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

async fn phases(job: &Job, token: &Token, log: &mut JobLog) -> Result<(), Failure> {
    let named = job.repository()?;
    let Some((repository, _)) = github::resolve(token, &named).await? else {
        return stop(format!(
            "GitHub does not show {named} to your grant. Nothing was built."
        ));
    };
    let Some(planned) = dockerfile_image::plan(token, &repository, log).await? else {
        return stop(format!(
            "{named} has no [image] on its default branch, so it has no Dockerfile image to rebuild. Nothing was built."
        ));
    };
    let fingerprint = dockerfile_image::rebuild(token, &planned, log).await?;
    log.say(format!(
        "Dockerfile image: rebuilt, {} is {fingerprint}; new Boxes boot it, Boxes that exist keep their disk",
        planned.key.alias()
    ))
    .await?;

    Ok(())
}
