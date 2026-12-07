//! The work of a Launch, in the order of `images/box/README.md`: the Machine, the Box files, then
//! secrets, Box and pairing in one connection.

use std::time::Duration;

use laravel::auth::social::Token;
use laravel::model::update;
use laravel::prelude::*;
use laravel::process::{OutputKind, Process, ProcessTimedOut};
use laravel::stream::StreamExt;

use super::{BoxName, BoxSecrets, KitchenSetup, LaunchTarget, SecretName, box_files_archive};
use crate::actions::box_github::{self, ForBox};
use crate::actions::boxes::{self, T3_PORT};
use crate::actions::github::{self, Repository};
use crate::actions::github_app::BoxAccess;
use crate::actions::given_secrets;
use crate::actions::job_log::{JobLog, Stream};
use crate::actions::jobs::{self, End};
use crate::actions::pairing::{self, PairingLinks};
use crate::actions::redact::Redactor;
use crate::actions::repository_secrets::{self, NoWriteAccess, Unanswered, Withheld};
use crate::actions::sc::{self, MachineState, ScFailed};
use crate::config::launch::Launch;
use crate::models::{BoxRecord, Job, JobState, LaunchResult, PhaseOutcome, User};

const PAIRING: &str = "pairing";

/// How often the job asks a Box that was just created or started whether it answers.
const ANSWER_TRIES: u32 = 30;

/// One attempt's time. It is under the queued job's own limit (`jobs::LaunchBox`), so the
/// attempt ends here, with a line in the log, and not in the queue's timeout.
const DEADLINE: Duration = Duration::from_secs(27 * 60);

/// A Launch that cannot go on, for a reason the launcher can read. It is the launch that failed,
/// not the Kitchen, so the queue does not try again.
struct Stopped {
    exit: Option<i64>,
    failure: String,
}

enum Failure {
    Stopped(Stopped),
    /// Something unexpected. The queue runs the job again, and every step converges.
    Error(laravel::Error),
}

impl<E: Into<laravel::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Error(error.into())
    }
}

fn stop<T>(failure: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Stopped(Stopped {
        exit: None,
        failure: failure.into(),
    }))
}

/// Runs one attempt of a Launch and records how it ended. Returns an error only for a failure
/// worth a second attempt.
pub async fn run(job: Job, token: Token) -> laravel::Result<()> {
    // The queue's copy of the job is as old as the dispatch. The row says what happened since:
    // an attempt that was interrupted, or a job that has ended and is delivered again.
    let Some(job) = Job::find(job.id).await? else {
        return Ok(());
    };
    if !job.state.is_unfinished() {
        return Ok(());
    }
    jobs::begin(&job).await?;

    let mut log = JobLog::open(&job).withhold_from(PAIRING);
    if job.state == JobState::Running {
        log.say("The Kitchen was interrupted during this launch. It runs again from the start; what is there is kept.")
            .await?;
    }

    let launched = match tokio::time::timeout(DEADLINE, launch(&job, &token, &mut log)).await {
        Ok(launched) => launched,
        Err(_) => {
            let phase = log.phase().unwrap_or_else(|| "1. machine".to_owned());
            log.say("!! the launch ran out of time and was stopped").await?;
            stop(format!(
                "The launch took longer than {} minutes and was stopped in phase {phase}. Launching again repairs the Box.",
                DEADLINE.as_secs() / 60
            ))
        }
    };
    match launched {
        Ok(()) => {
            log.end(PhaseOutcome::Done).await?;
            conclude(&job, End::done()).await
        }
        Err(Failure::Stopped(stopped)) => {
            log.end(PhaseOutcome::Failed).await?;
            conclude(&job, End::failed(stopped.exit, stopped.failure)).await
        }
        Err(Failure::Error(error)) => {
            log.say(format!("error: {error}")).await?;
            log.end(PhaseOutcome::Failed).await?;
            Err(error)
        }
    }
}

/// Ends a launch's job and notes the result on the Box's record.
pub async fn conclude(job: &Job, end: End) -> laravel::Result<()> {
    let result = if end.state == JobState::Done {
        LaunchResult::Done
    } else {
        LaunchResult::Failed
    };
    if jobs::end(job, end).await?
        && let Some(mut record) = BoxRecord::first_where(BoxRecord::machine.eq(&job.machine)).await?
    {
        update!(record { last_launch: result }).await?;
    }

    Ok(())
}

async fn launch(job: &Job, token: &Token, log: &mut JobLog) -> Result<(), Failure> {
    let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(&job.machine)).await? else {
        return stop("The Box's record is gone, so there is nothing to launch.");
    };
    let target = record.target()?;
    let name = record.name()?;
    let config = laravel::config();
    let settings = config.section::<Launch>();

    let mut secrets = BoxSecrets::default();
    let mut given = Vec::new();
    let proxy_url = match (&settings.proxy_url, &settings.proxy_api_key) {
        (Some(url), Some(key)) => {
            secrets.set("PROXY_API_KEY", key);
            given.push(key.clone());
            url.as_str()
        }
        (Some(_), None) => {
            return stop(
                "KITCHEN_PROXY_URL is set without KITCHEN_PROXY_API_KEY. An operator must set both, or neither.",
            );
        }
        (None, _) => "-",
    };
    let for_box = github_token(&record, &target, token, &mut secrets, log).await?;
    if let Some(host) = github::enterprise_host() {
        secrets.tell("GH_HOST", host);
    }
    // The job's page is for every reader of the repository, and the Box may print a value this
    // Launch does not hand over: one kept back from a reader, or one from an earlier Launch.
    log.redact_known(Redactor::of_launch(&record).await?);
    log.redact(secrets.values());

    log.begin(1, "machine").await?;
    let kitchen_setup = kitchen_setup(token, &target, &record.branch, log).await?;
    given.extend(repository_secrets(token, &target.repository, &kitchen_setup.1, &mut secrets, log).await?);
    // Before anything reaches the Box: its summary removes what it was given, also a value that
    // is replaced or removed later.
    given_secrets::remember(name.as_str(), record.created_at, &given).await?;
    machine(&name, &kitchen_setup.1, log).await?;

    log.begin(2, "files").await?;
    let archive = box_files_archive(kitchen_setup.0.as_deref())?;
    let sent = run_logged(
        sc::connect(
            &name,
            "mkdir -p ~/.kitchen-setup && rm -f ~/.kitchen-setup/kitchen-setup.toml && tar -x -C ~/.kitchen-setup",
        )?
        .input(archive)
        .timeout(2.minutes()),
        log,
    )
    .await?;
    if sent != Some(0) {
        return stop("The Box files could not be sent to the Box.");
    }

    let renewal = for_box.offer(&record).await?;
    secrets.set("GH_RENEWAL_SECRET", renewal.as_str());
    log.redact(secrets.values());
    log.begin(3, "secrets").await?;
    let command = format!(
        "{{ bash ~/.kitchen-setup/box/box.sh secrets && echo '== 4. box' && \
         bash ~/.kitchen-setup/box/box.sh {repository} {kind} {number} {proxy_url} {T3_PORT} && \
         echo '== 5. {PAIRING}' && bash ~/.kitchen-setup/box/box.sh pair; }} 2>&1",
        repository = target.repository,
        kind = target.kind_word(),
        number = target
            .number()
            .map_or_else(|| "-".to_owned(), |number| number.to_string()),
    );
    let mut thread_path = None;
    let mut router_ready = false;
    let exit = stream(
        sc::connect(&name, &command)?
            .input(secrets.stdin())
            .timeout(25.minutes()),
        log,
        |line| {
            if let Some(path) = pairing::thread_path(line) {
                thread_path = Some(path.to_owned());
            }
            if line == boxes::ROUTER_READY {
                router_ready = true;
            }
        },
    )
    .await?;
    // `== 4. box` follows `box.sh secrets` in the one command, so a Box that reached it says it
    // has written the renewal secret, and the secret before it ends here. The line is the Box's
    // signal and no proof: it arrives in the Box's output (`box_github::handover`). A stream
    // that ended earlier says nothing, and the Box's next renewal proves the secret.
    if log.phase_number().is_some_and(|phase| phase >= 4) {
        box_github::proved(&renewal.hash()).await?;
    }

    let machine = sc::machines()
        .await
        .ok()
        .and_then(|machines| machines.into_iter().find(|machine| machine.name == name.as_str()));
    let hostname = machine.as_ref().and_then(boxes::public_hostname).map(str::to_owned);
    if let Some(machine) = &machine {
        let address = machine.private_ip.as_deref().unwrap_or("its private address");
        log.say(match &hostname {
            Some(hostname) if router_ready => {
                format!("The Box's T3 is at https://{hostname}, on the tenant's network.")
            }
            Some(hostname) => format!(
                "The Box has the hostname {hostname}, but its router does not answer, so its links are on its \
                 private address, {address}, on the tenant's network."
            ),
            None => format!(
                "The Box has no public hostname: the Launch Project has no Project Domain. Its links are on its \
                 private address, {address}, on the tenant's network."
            ),
        })
        .await?;
    }
    let links = PairingLinks::find(
        thread_path.as_deref(),
        log.withheld().iter().map(String::as_str),
        machine
            .as_ref()
            .and_then(|machine| boxes::t3_origin(machine, router_ready))
            .as_deref(),
    )
    .map(|links| PairingLinks {
        hostname: hostname.filter(|_| router_ready),
        ..links
    });
    match (exit, links) {
        (Some(0), Some(links)) => {
            pairing::keep(job.id, &links).await?;
            let mut record = record;
            update!(record {
                paired_at: laravel::now()
            })
            .await?;

            Ok(())
        }
        (exit, _) => {
            // The pairing's output holds a token. Of a pairing that failed, only T3's own
            // failure line is kept.
            let safe: Vec<String> = log
                .withheld()
                .iter()
                .filter(|line| pair_failed_line(line))
                .cloned()
                .collect();
            for line in safe {
                log.say(line).await?;
            }
            let phase = log.phase().unwrap_or_else(|| "3. secrets".to_owned());
            let failure = match exit {
                Some(0) if phase.ends_with(PAIRING) => "The Box gave no pairing link.".to_owned(),
                Some(0) => format!("The connection to the Box ended in phase {phase}, before the pairing."),
                Some(code) => {
                    format!("The launch failed in phase {phase} (exit {code}). Launching again repairs the Box.")
                }
                None => format!("The launch was stopped in phase {phase}. Launching again repairs the Box."),
            };

            Err(Failure::Stopped(Stopped {
                exit: exit.map(i64::from),
                failure,
            }))
        }
    }
}

/// The Box's GitHub token: the Kitchen's own installation token for the Box's repository, at
/// what the launcher may do there. Without it the Launch stops: a Box never gets the launcher's
/// token in its place.
async fn github_token(
    record: &BoxRecord,
    target: &LaunchTarget,
    token: &Token,
    secrets: &mut BoxSecrets,
    log: &mut JobLog,
) -> Result<ForBox, Failure> {
    let Some(launcher) = User::find(record.user_id).await? else {
        return stop("The Box's launcher is gone, so there is nothing to launch.");
    };
    match box_github::for_launch(&launcher, token, &target.repository).await? {
        Ok(for_box) => {
            log.say(format!(
                "github: the Kitchen's GitHub App token for {}, {} access",
                target.repository,
                match for_box.access {
                    BoxAccess::Write => "write",
                    BoxAccess::Read => "read",
                }
            ))
            .await?;
            for_box.hand_over(&launcher, secrets);
            Ok(for_box)
        }
        Err(refused) => {
            log.say(format!("!! {refused}")).await?;
            stop(format!("{refused} Nothing was created or changed."))
        }
    }
}

/// The repository's `kitchen-setup.toml` on the Launch's branch, else on the default branch: its
/// text, to send to the Box, and what the Kitchen reads of it.
async fn kitchen_setup(
    token: &Token,
    target: &LaunchTarget,
    branch: &str,
    log: &mut JobLog,
) -> Result<(Option<String>, KitchenSetup), Failure> {
    let repository = &target.repository;
    let branch = if github::branch_exists(token, repository, branch).await? {
        Some(branch)
    } else {
        None
    };
    let on = branch.map_or_else(
        || "the default branch".to_owned(),
        |branch| format!("the branch {branch}"),
    );
    let Some(text) = github::file(token, repository, "kitchen-setup.toml", branch).await? else {
        log.say(format!("kitchen-setup.toml: none on {on}")).await?;
        return Ok((None, KitchenSetup::default()));
    };
    log.say(format!("kitchen-setup.toml: from {on}")).await?;

    match KitchenSetup::parse(&text) {
        Ok(setup) => Ok((Some(text), setup)),
        Err(error) => {
            log.say(error.to_string()).await?;
            stop(format!(
                "{repository}'s kitchen-setup.toml on {on} is refused: {}. Nothing was created or changed.",
                error.reason()
            ))
        }
    }
}

/// The repository's secrets that `kitchen-setup.toml` asks for and that have a value, added to
/// what the Box gets, and returned. A launcher who cannot write to the repository gets none of
/// them, and the log says which. A required one without a value stops the Launch here, before the
/// Machine. So does a required one when GitHub does not say which repository the name means:
/// whether it has a value is then unknown.
async fn repository_secrets(
    token: &Token,
    repository: &Repository,
    setup: &KitchenSetup,
    secrets: &mut BoxSecrets,
    log: &mut JobLog,
) -> Result<Vec<String>, Failure> {
    let found = repository_secrets::for_launch(token, repository, &setup.secrets).await?;
    for (name, value) in &found.values {
        secrets.set(name.as_str(), value);
        log.say(format!("secret {name}: set")).await?;
    }
    log.redact(secrets.values());
    if let Some(Withheld {
        why: NoWriteAccess::Unanswered(why),
        ..
    }) = &found.withheld
    {
        let required: Vec<&str> = setup
            .secrets
            .iter()
            .filter(|ask| ask.required)
            .map(|ask| ask.name.as_str())
            .collect();
        if !required.is_empty() {
            let unchecked = format!(
                "so the Kitchen could not check the required secret{} {} of {repository}",
                if required.len() == 1 { "" } else { "s" },
                required.join(", "),
            );
            return stop(
                match why {
                    Unanswered::Outage => format!("GitHub did not answer, {unchecked}. Launch again in a moment."),
                    Unanswered::RateLimited(limit) => format!(
                        "GitHub's rate limit is used up, {unchecked}.{} Launch again {}.",
                        limit
                            .message
                            .as_deref()
                            .map(|message| format!(" GitHub says: {}", sentence(message)))
                            .unwrap_or_default(),
                        limit
                            .resets_at
                            .map_or_else(|| "later".to_owned(), |at| format!("after {at}")),
                    ),
                    Unanswered::TokenExpired => format!(
                        "GitHub no longer takes the launcher's token, {unchecked}. Launch again: the Kitchen gets a new token from GitHub first."
                    ),
                } + " Nothing was created or changed.",
            );
        }
    }
    if let Some(withheld) = &found.withheld {
        let names: Vec<&str> = withheld.names.iter().map(SecretName::as_str).collect();
        log.say(format!(
            "secret{} {}: not handed to the Box. {}",
            if names.len() == 1 { "" } else { "s" },
            names.join(", "),
            match &withheld.why {
                NoWriteAccess::Denied =>
                    format!("That takes write access to {repository}, which the launcher does not have."),
                NoWriteAccess::Unanswered(Unanswered::Outage) =>
                    format!("GitHub did not say whether the launcher can write to {repository}."),
                NoWriteAccess::Unanswered(Unanswered::RateLimited(limit)) => format!(
                    "GitHub's rate limit is used up{}, so it did not say whether the launcher can write to {repository}.",
                    limit.resets_at.map(|at| format!(" until {at}")).unwrap_or_default(),
                ),
                NoWriteAccess::Unanswered(Unanswered::TokenExpired) => format!(
                    "GitHub no longer takes the launcher's token, so it did not say whether the launcher can write to {repository}."
                ),
            },
        ))
        .await?;
    }
    for ask in &found.missing {
        let what = if ask.required {
            "required, and it has no value"
        } else {
            "optional, and it has no value, so the Box goes without it"
        };
        log.say(format!("secret {}: {what}", ask.name)).await?;
    }

    let missing: Vec<&str> = found.missing_required().map(|ask| ask.name.as_str()).collect();
    if missing.is_empty() {
        return Ok(found.values.into_iter().map(|(_, value)| value).collect());
    }
    stop(format!(
        "{repository} needs the secret{} {}, which has no value. An admin of the repository sets it at {}. Nothing was created or changed.",
        if missing.len() == 1 { "" } else { "s" },
        missing.join(", "),
        repository_secrets::page_url(repository),
    ))
}

/// GitHub's words as one sentence that ends in a full stop.
fn sentence(message: &str) -> String {
    let message = message.trim();
    if message.ends_with(['.', '!', '?']) {
        message.to_owned()
    } else {
        format!("{message}.")
    }
}

/// Phase 1: the Box's Machine exists, runs and answers.
async fn machine(name: &BoxName, setup: &KitchenSetup, log: &mut JobLog) -> Result<(), Failure> {
    let machines = match sc::machines().await {
        Ok(machines) => machines,
        Err(error) => {
            let Some(failed) = error.downcast_ref::<ScFailed>() else {
                return Err(error.into());
            };
            log.say(&failed.what).await?;
            log.say(&failed.output).await?;
            return stop("Sandcastle did not list the Launch Project's Machines. Nothing was created.");
        }
    };

    let config = laravel::config();
    let image = &config.section::<Launch>().box_image;
    match machines.iter().find(|machine| machine.name == name.as_str()) {
        Some(machine) if machine.state == MachineState::Running => {
            log.say("exists").await?;
            log.outcome(PhaseOutcome::Already);
        }
        Some(_) => {
            log.say("exists, stopped").await?;
            if run_logged(sc::start(name)?, log).await? != Some(0) {
                return stop("The Box's Machine could not be started.");
            }
            log.say("started").await?;
        }
        None => {
            let attempts = setup.features.host_access();
            let mut created = false;
            for (index, access) in attempts.iter().enumerate() {
                if index > 0 {
                    log.say("!! that failed; kitchen-setup.toml does not require all of it, so the Box is created with what it requires")
                        .await?;
                }
                log.say(format!(
                    "creating from {image}{}{}{}",
                    if access.nesting { ", with nesting" } else { "" },
                    if access.kvm { ", with /dev/kvm" } else { "" },
                    if access.vsock { ", with vsock and vhost-net" } else { "" },
                ))
                .await?;
                if run_logged(sc::create(name, image, *access)?, log).await? == Some(0) {
                    created = true;
                    break;
                }
            }
            if !created {
                return stop(format!(
                    "The Box's Machine could not be created from the image {image}. `mise run image:box:build-in-project` and `image:box:promote` make that image in the Launch Project."
                ));
            }
        }
    }

    // `sc create` returns during the first boot; `sc connect` waits for it.
    for attempt in 1..=ANSWER_TRIES {
        let answered = sc::connect(name, "true")?.timeout(2.minutes()).run().await;
        if matches!(&answered, Ok(result) if result.successful()) {
            return Ok(());
        }
        if attempt < ANSWER_TRIES {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    stop("The Box's Machine does not answer `sc connect`.")
}

/// Runs a short command and writes what it printed to the log. `None` when it was stopped.
async fn run_logged(process: Process, log: &mut JobLog) -> Result<Option<i32>, Failure> {
    stream(process, log, |_| {}).await
}

/// Runs a command and writes its output to the log as it arrives, both streams. `seen` gets each
/// stored line. Returns the exit code, or `None` when the command was stopped or ran out of
/// time. Never the output: after the pairing begins it holds a token.
async fn stream(process: Process, log: &mut JobLog, mut seen: impl FnMut(&str)) -> Result<Option<i32>, Failure> {
    let mut running = match process.quietly().start() {
        Ok(running) => running,
        Err(error) => {
            log.say(format!("could not run sc: {error}")).await?;
            return stop("The Kitchen could not run `sc`. An operator must check KITCHEN_SC_BIN.");
        }
    };
    {
        let mut chunks = running.chunks();
        while let Some(output) = chunks.next().await {
            let from = match output.kind() {
                OutputKind::Stdout => Stream::Stdout,
                OutputKind::Stderr => Stream::Stderr,
            };
            for line in log.output(from, &output.text()).await? {
                seen(&line);
            }
        }
    }
    for line in log.flush().await? {
        seen(&line);
    }

    match running.wait().await {
        Ok(result) => Ok(result.exit_code()),
        Err(error) if error.is::<ProcessTimedOut>() => {
            log.say("!! the command did not finish in time and was stopped").await?;
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// `!! t3 pair failed (exit 3)`, the one line of a pairing's output that is safe to keep.
fn pair_failed_line(line: &str) -> bool {
    line.strip_prefix("!! t3 pair failed (exit ")
        .and_then(|rest| rest.strip_suffix(')'))
        .is_some_and(|code| !code.is_empty() && code.chars().all(|c| c.is_ascii_digit()))
}
