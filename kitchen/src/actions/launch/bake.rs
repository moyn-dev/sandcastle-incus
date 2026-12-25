//! A bake (#395): a Box of the repository's default branch, set up with the Kitchen's GitHub App
//! and the Repository secrets, cleaned of what belongs to one Box (`box.sh generalize`), and
//! saved as the repository's Repository image. It runs the phases of a Launch with the App alone,
//! so a scheduled bake needs nobody.
//!
//! The stable alias moves in one change at the end. Every failure before that leaves it as it was.
//! The bake Machine holds the Repository secrets, so it is deleted whenever a bake ends, and one
//! that could not be deleted is deleted first by the next bake.
//!
//! Before the alias moves, a throwaway Machine of the bake Machine's name is created from the new
//! build (#570): the storage pool unpacks an image the first time a Machine is created from it,
//! and that took minutes at the first Launch. The same two deletes remove it.

use std::time::Duration;

use laravel::prelude::*;
use tokio::time::Instant;

use super::run::{self, Failure, FromImage, Stopped, UNREADABLE_VALUE, stop};
use super::{BoxName, BoxSecrets, KitchenSetup};
use crate::actions::box_github::{BoxGitHubToken, ForBox};
use crate::actions::box_images;
use crate::actions::boxes::T3_PORT;
use crate::actions::github::{self, Repository, ResolvedRepository};
use crate::actions::github_app::{self, BoxAccess, BoxRepository, Named};
use crate::actions::job_log::JobLog;
use crate::actions::jobs::{self, Begun, End};
use crate::actions::redact::{self, Redactor};
use crate::actions::repository_image::{self, RepositoryImage};
use crate::actions::sc::{self, ImageAlias, ScFailed};
use crate::config::launch::Launch;
use crate::models::{Job, PhaseOutcome};

/// One attempt's time. With the delete of the bake Machine after it (`sc ls` and `sc delete`, five
/// and a half minutes at most), it is under the queued job's own limit (`jobs::BakeRepositoryImage`).
const DEADLINE: Duration = Duration::from_secs(24 * 60);

/// What the warm-up leaves of the deadline for the phases after it: the alias (two and a half
/// minutes at most) and the removal of old builds.
const AFTER_READY: Duration = Duration::from_secs(5 * 60);

/// The least time worth starting a step of the warm-up with.
const READY_LEAST: Duration = Duration::from_secs(60);

/// Who a bake's commits would be by. `box.sh` sets git's identity only when none is set, and
/// `generalize` removes it, so no Box from the image commits under it.
const GIT_NAME: &str = "Kitchen";

/// What the bake's last line starts with: the tool versions the bake Machine has (#576), as
/// `<mise>@<version>,…`, which the image's description keeps.
const TOOLS_PREFIX: &str = "kitchen-image-tools=";

/// Prints [`TOOLS_PREFIX`] and the installed tools, each `<mise>@<version>`, from `mise ls`. A
/// failure prints nothing, and the image records no versions.
const TOOLS_LINE: &str = r#"(cd && mise ls --current --json) 2>/dev/null | jq -r '[to_entries[] | select(.value[0].installed == true and (.value[0].version | type) == "string") | "\(.key)@\(.value[0].version)"] | "kitchen-image-tools=" + join(",")'"#;

/// Runs one attempt of a bake and records how it ended. Returns an error only for a failure worth
/// a second attempt.
pub async fn bake(job: Job) -> laravel::Result<()> {
    let Some(begun) = jobs::begin(&job).await? else {
        return Ok(());
    };

    let mut log = JobLog::open(&job);
    if begun == Begun::Again {
        log.say("The Kitchen was interrupted during this bake. It runs again from the start.")
            .await?;
    }

    let deadline = Instant::now() + DEADLINE;
    let baked = match tokio::time::timeout_at(deadline, phases(&job, &mut log, deadline)).await {
        Ok(baked) => baked,
        Err(_) => {
            log.say("!! the bake ran out of time and was stopped").await?;
            stop(format!(
                "The bake took longer than {} minutes and was stopped. The Repository image is as it was.",
                DEADLINE.as_secs() / 60
            ))
        }
    };
    if let Err(error) = delete_machine(&job.machine, &mut log).await {
        tracing::warn!(machine = %job.machine, %error, "a bake could not delete its Machine");
    }
    match baked {
        Ok(()) => {
            log.end(PhaseOutcome::Done).await?;
            jobs::end(&job, End::done()).await?;
            Ok(())
        }
        Err(Failure::Stopped(Stopped { exit, failure })) => {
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

async fn phases(job: &Job, log: &mut JobLog, deadline: Instant) -> Result<(), Failure> {
    let Some(repository) = job.repository()? else {
        return run::stop("The bake's job names no repository.");
    };
    let name: BoxName = job.machine.parse()?;
    match Redactor::of_repository(&repository).await {
        Ok(known) => log.redact_known(known),
        Err(error) if redact::undecryptable(&error) => return stop(UNREADABLE_VALUE),
        Err(error) => return Err(error.into()),
    }

    let read = default_branch(&repository, log).await?;
    let setup = &read.setup;
    let mut secrets = BoxSecrets::default();
    let for_box = github_token(&repository, read.resolved.clone(), setup, &mut secrets, log).await?;
    log.redact(secrets.values());

    log.begin(1, "machine").await?;
    let found = run::repository_secrets(&for_box, &repository, setup, &mut secrets, log).await?;
    let secrets_hash =
        repository_image::secrets_hash(found.iter().map(|found| (found.name.as_str(), found.value.as_str())));
    let alias = repository_image::alias_of(&repository);
    let base = base_image(&name, log).await?;
    run::create(&name, setup, &[FromImage::box_image()], sc::create, log).await?;
    run::answer(&name).await?;

    log.begin(2, "files").await?;
    run::send_files(&name, read.kitchen_setup.as_deref(), None, log).await?;

    log.begin(3, "secrets").await?;
    let command = format!(
        "{{ bash ~/.kitchen-setup/box/box.sh secrets && echo '== 4. box' && \
         bash ~/.kitchen-setup/box/box.sh {repository} repo - - {T3_PORT} && \
         echo '== 5. generalize' && bash ~/.kitchen-setup/box/box.sh generalize && \
         {{ {TOOLS_LINE} || true; }}; }} 2>&1"
    );
    let mut tools = None;
    let exit = run::stream(
        sc::connect(&name, &command)?
            .input(secrets.stdin())
            .timeout(22.minutes()),
        log,
        |line| {
            if let Some(list) = line.strip_prefix(TOOLS_PREFIX) {
                tools = box_images::parse_tool_list(list.trim());
            }
        },
    )
    .await?;
    if exit != Some(0) {
        let phase = log.phase().unwrap_or_else(|| "3. secrets".to_owned());
        return Err(Failure::Stopped(Stopped {
            exit: exit.map(i64::from),
            failure: format!("The bake failed in phase {phase}. The Repository image is as it was."),
        }));
    }

    log.begin(6, "image").await?;
    if run::run_logged(sc::stop(&name)?, log).await? != Some(0) {
        return stop("The bake Machine could not be stopped. The Repository image is as it was.");
    }
    let build = repository_image::build_of(&alias, laravel::now().into());
    if run::run_logged(sc::save_image(&name, &build)?, log).await? != Some(0) {
        return stop(format!(
            "The bake Machine could not be saved as {build}. The Repository image is as it was."
        ));
    }

    log.begin(7, "ready").await?;
    make_ready(&name, &build, deadline, log).await?;

    log.begin(8, "alias").await?;
    let aliases = aliases(log).await?;
    let Some(target) = fingerprint(&aliases, &build) else {
        return stop(format!(
            "Sandcastle saved {build} but lists no image of that name. The Repository image is as it was."
        ));
    };
    let before = fingerprint(&aliases, &alias);
    let image = RepositoryImage {
        alias: alias.clone(),
        repository: for_box.repository.id(),
        build: build.clone(),
        base,
        setup: read.setup_hash,
        secrets: secrets_hash,
        siblings: for_box
            .token
            .siblings()
            .into_iter()
            .flat_map(|siblings| siblings.reached().map(|sibling| sibling.as_str().to_ascii_lowercase()))
            .collect(),
        tools,
    };
    let moved = sc::move_alias(&alias, &target, &image.description())?;
    if run::run_logged(moved, log).await? != Some(0) {
        return stop(format!(
            "{alias} could not be moved to {build}. The Repository image is as it was."
        ));
    }
    // The build the alias named before stays, for a rollback.
    let previous: Vec<&str> = aliases
        .iter()
        .filter(|found| repository_image::is_build_of(&found.name, &alias))
        .filter(|found| before.as_deref() == Some(found.fingerprint.as_str()) && found.name != build)
        .map(|found| found.name.as_str())
        .collect();
    log.say(match previous.first() {
        Some(previous) => format!("{alias} names {build}, before {previous}"),
        None => format!("{alias} names {build}, before nothing"),
    })
    .await?;

    log.begin(9, "remove").await?;
    for old in aliases
        .iter()
        .filter(|found| repository_image::is_build_of(&found.name, &alias))
        .filter(|found| found.name != build && !previous.contains(&found.name.as_str()))
    {
        if run::run_logged(sc::remove_image(&old.name)?, log).await? != Some(0) {
            log.say(format!("!! {} stays; the next bake removes it", old.name))
                .await?;
        }
    }

    Ok(())
}

/// Creates a throwaway Machine from `build` under the bake Machine's name, so the storage pool
/// unpacks the image now and not at the first Launch from it. The delete at the end of the bake,
/// and the next bake's delete of a Machine left from an earlier one, remove it, and no Launch names
/// it. Whatever goes wrong is a `!!` line and the bake goes on: a slow first Launch is better than
/// an old image.
async fn make_ready(name: &BoxName, build: &str, deadline: Instant, log: &mut JobLog) -> laravel::Result<()> {
    let started = Instant::now();
    let why = match ready(name, build, deadline, log).await {
        Ok(None) => {
            return log
                .say(format!(
                    "{build} is ready: a Machine from it was created in {}s",
                    started.elapsed().as_secs()
                ))
                .await;
        }
        Ok(Some(why)) => why,
        Err(Failure::Stopped(stopped)) => stopped.failure,
        Err(Failure::Error(error)) => error.to_string(),
    };
    log.say(format!(
        "!! {build} is not ready: {why}. The first Launch from it unpacks it"
    ))
    .await
}

/// `None` when a Machine was created from `build`, else why not.
async fn ready(name: &BoxName, build: &str, deadline: Instant, log: &mut JobLog) -> Result<Option<String>, Failure> {
    let Some(left) = left_for_ready(deadline) else {
        return Ok(Some("too little of the bake's time is left".to_owned()));
    };
    if run::run_logged(sc::delete(name)?.timeout(left.min(Duration::from_secs(5 * 60))), log).await? != Some(0) {
        return Ok(Some(format!("{name} could not be deleted first")));
    }
    let Some(left) = left_for_ready(deadline) else {
        return Ok(Some("too little of the bake's time is left".to_owned()));
    };
    if run::run_logged(
        sc::create_throwaway(name, build)?.timeout(left.min(Duration::from_secs(10 * 60))),
        log,
    )
    .await?
        != Some(0)
    {
        return Ok(Some("no Machine could be created from it".to_owned()));
    }

    Ok(None)
}

/// The time a step of the warm-up may take, so that the phases after it keep `AFTER_READY`.
fn left_for_ready(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())?
        .checked_sub(AFTER_READY)
        .filter(|left| *left >= READY_LEAST)
}

/// Deletes the bake Machine when it is there, after a bake that went well or not: it holds the
/// Repository secrets. One that stays is a line in the log, and the next bake deletes it first.
async fn delete_machine(machine: &str, log: &mut JobLog) -> laravel::Result<()> {
    let name: BoxName = machine.parse()?;
    let there = match sc::machines().await {
        Ok(machines) => machines.iter().any(|machine| machine.name == name.as_str()),
        Err(_) => true,
    };
    if !there {
        return Ok(());
    }
    match run::run_logged(sc::delete(&name)?, log).await {
        Ok(Some(0)) => log.say(format!("{name} deleted")).await,
        Ok(_) | Err(Failure::Stopped(_)) => {
            log.say(format!("!! {name} stays; the next bake deletes it first"))
                .await
        }
        Err(Failure::Error(error)) => Err(error),
    }
}

/// What the repository's default branch says, read with the Kitchen's own App.
struct DefaultBranch {
    /// GitHub's answer about which repository the name means.
    resolved: ResolvedRepository,
    kitchen_setup: Option<String>,
    setup: KitchenSetup,
    setup_hash: String,
}

async fn default_branch(repository: &Repository, log: &mut JobLog) -> Result<DefaultBranch, Failure> {
    let Some(reader) = github_app::repository_reader(repository.owner()).await? else {
        return stop(format!(
            "The Kitchen's GitHub App is not installed on {}, so it bakes no image of {repository}.",
            repository.owner()
        ));
    };
    let Named::Repository(resolved) = reader.named(repository).await? else {
        return stop(format!("The Kitchen's GitHub App sees no repository {repository}."));
    };
    let reading = match github_app::installation_token(repository).await? {
        Ok(reading) => reading,
        Err(unavailable) => return stop(unavailable.to_string()),
    };
    let kitchen_setup = github::file_for_app(reading.secret(), repository, "kitchen-setup.toml").await?;
    let mise = github::file_for_app(reading.secret(), repository, "mise.toml").await?;
    let setup_hash = repository_image::setup_hash(kitchen_setup.as_deref(), mise.as_deref());

    let setup = match &kitchen_setup {
        None => {
            log.say("kitchen-setup.toml: none on the default branch").await?;
            KitchenSetup::default()
        }
        Some(text) => match KitchenSetup::parse_branch(text) {
            Ok(read) => {
                log.say("kitchen-setup.toml: from the default branch").await?;
                for left_out in &read.left_out {
                    log.say(left_out.to_string()).await?;
                }
                read.setup
            }
            Err(error) => {
                log.say(error.to_string()).await?;
                return stop(format!(
                    "{repository}'s kitchen-setup.toml on the default branch is refused: {}. Nothing was baked.",
                    error.reason()
                ));
            }
        },
    };

    Ok(DefaultBranch {
        resolved,
        kitchen_setup,
        setup,
        setup_hash,
    })
}

/// The bake's GitHub token: the App's, at write access, for the repository and the siblings the
/// App's installation reaches. No renewal secret: a bake ends inside the token's hour.
async fn github_token(
    repository: &Repository,
    resolved: ResolvedRepository,
    setup: &KitchenSetup,
    secrets: &mut BoxSecrets,
    log: &mut JobLog,
) -> Result<ForBox, Failure> {
    let own = BoxRepository {
        id: resolved.id(),
        name: repository,
    };
    let siblings = github_app::siblings_for_bake(own, &setup.siblings).await;
    let minted = match github_app::box_token(own, BoxAccess::Write, siblings, setup.packages).await {
        Err(error) if redact::undecryptable(&error) => return stop(UNREADABLE_VALUE),
        answered => answered?,
    };
    let token = match minted {
        Ok(token) => token,
        Err(refused) => {
            log.say(format!("!! {refused}")).await?;
            return stop(format!("{refused} Nothing was baked."));
        }
    };
    log.say(format!(
        "github: the Kitchen's GitHub App token for {repository}, write access"
    ))
    .await?;
    for line in token.siblings().launch_lines(BoxAccess::Write, repository.owner()) {
        log.say(line).await?;
    }

    let config = laravel::config();
    let settings = config.section::<Launch>();
    secrets.set("GH_TOKEN", token.token.secret());
    secrets.tell("GH_TOKEN_EXPIRES_AT", token.expires_at.as_second().to_string());
    secrets.tell("GH_GIT_NAME", GIT_NAME);
    secrets.tell("GH_GIT_EMAIL", git_email());
    if let Some(host) = github::enterprise_host() {
        secrets.tell("GH_HOST", host);
    }
    // As a Launch does: the git cache clones with --dissociate, so the image holds no link to /workspace.
    secrets.tell("KITCHEN_GIT_CACHE", if settings.git_cache { "1" } else { "0" });
    if let (Some(user), Some(pull)) = (&settings.ghcr_pull_user, &settings.ghcr_pull_token) {
        secrets.tell("GHCR_PULL_USER", user);
        secrets.set("GHCR_PULL_TOKEN", pull);
    }

    // The token and the secrets follow GitHub's one answer about which repository the name means.
    Ok(ForBox {
        token: BoxGitHubToken::Installation(token),
        access: BoxAccess::Write,
        repository: resolved,
        read_only: None,
    })
}

/// `kitchen@<the Kitchen's host>`: an address of no person.
fn git_email() -> String {
    let url = laravel::config().app.url.clone();
    let host = url
        .split_once("://")
        .map_or(url.as_str(), |(_, rest)| rest)
        .split(['/', ':'])
        .next()
        .unwrap_or_default()
        .to_owned();

    format!("kitchen@{}", if host.is_empty() { "localhost" } else { &host })
}

/// Deletes a bake Machine an earlier bake left, and answers the fingerprint of the Box image this
/// bake starts from.
async fn base_image(name: &BoxName, log: &mut JobLog) -> Result<String, Failure> {
    let machines = match sc::machines().await {
        Ok(machines) => machines,
        Err(error) => return listing_failed(error, log).await,
    };
    if machines.iter().any(|machine| machine.name == name.as_str()) {
        log.say(format!(
            "{name} is left from a bake that did not finish; it is deleted first"
        ))
        .await?;
        if run::run_logged(sc::delete(name)?, log).await? != Some(0) {
            return stop(format!(
                "{name}, left from an earlier bake, could not be deleted. The Repository image is as it was."
            ));
        }
    }

    let box_image = FromImage::box_image();
    let aliases = aliases(log).await?;
    let Some(base) = fingerprint(&aliases, box_image.alias()) else {
        return stop(format!(
            "The Launch Project has no image {}, so there is nothing to bake from.",
            box_image.alias()
        ));
    };
    log.say(format!("{} is {base}", box_image.alias())).await?;

    Ok(base)
}

async fn aliases(log: &mut JobLog) -> Result<Vec<ImageAlias>, Failure> {
    match sc::image_aliases().await {
        Ok(aliases) => Ok(aliases),
        Err(error) => listing_failed(error, log).await,
    }
}

async fn listing_failed<T>(error: laravel::Error, log: &mut JobLog) -> Result<T, Failure> {
    let Some(failed) = error.downcast_ref::<ScFailed>() else {
        return Err(error.into());
    };
    log.say(&failed.what).await?;
    log.say(&failed.output).await?;

    stop("Sandcastle did not answer. The Repository image is as it was.")
}

fn fingerprint(aliases: &[ImageAlias], name: &str) -> Option<String> {
    aliases
        .iter()
        .find(|found| found.name == name)
        .map(|found| found.fingerprint.clone())
}
