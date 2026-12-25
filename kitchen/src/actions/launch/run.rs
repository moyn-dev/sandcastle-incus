//! The work of a Launch, in the order of `images/box/README.md`: the Machine, the Box files, then
//! secrets, Box and pairing in one connection.

use std::time::Duration;

use laravel::auth::social::Token;
use laravel::model::update;
use laravel::prelude::*;
use laravel::process::{OutputKind, Process, ProcessTimedOut};
use laravel::stream::StreamExt;

use super::dockerfile_image::{self, Chosen};
use super::image_wait::{self, Carried, Waiting};
use super::tool_bundle::{self, ToolBundles};
use super::{
    BoxName, BoxSecrets, FirstThread, HostAccess, KitchenSetup, LaunchTarget, Packages, SiblingName, Siblings,
    TargetKind, box_files_archive,
};
use crate::actions::archives;
use crate::actions::box_changes;
use crate::actions::box_github::{self, BoxGitHubToken, ForBox, SecretHash};
use crate::actions::boxes::{self, T3_PORT};
use crate::actions::github::{self, Repository};
use crate::actions::github_app::BoxAccess;
use crate::actions::given_secrets;
use crate::actions::job_log::{JobLog, Stream};
use crate::actions::jobs::{self, Begun, End};
use crate::actions::one_password::Lacks;
use crate::actions::pairing::{self, PairingLinks};
use crate::actions::redact::{self, Redactor};
use crate::actions::repository_image::{self, Choice};
use crate::actions::repository_secrets::{self, Found, Missing};
use crate::actions::sc::{self, ImageAlias, MachineState, ScFailed};
use crate::actions::t3_hub;
use crate::config::box_token::BoxTokenMode;
use crate::config::launch::Launch;
use crate::models::{BoxRecord, GivenFrom, Job, JobState, LaunchOutcome, LaunchResult, PhaseOutcome, T3Hub, User};

pub(super) const PAIRING: &str = "pairing";

/// Why a Launch stops when a value it needs cannot be decrypted: one its log must hide, or a
/// secret of the App that mints the Box's token.
pub(super) const UNREADABLE_VALUE: &str = "The Kitchen cannot decrypt a value this launch needs: one the launch log must hide \
                                           for this Box or its repository, or a secret of the Kitchen's GitHub App. That \
                                           is what a changed APP_KEY leaves behind: an operator must put the key the \
                                           value was written with into APP_PREVIOUS_KEYS. No Machine was created or \
                                           changed.";

/// How often the job asks a Box that was just created or started whether it answers.
const ANSWER_TRIES: u32 = 30;

/// One attempt's time. It is under the queued job's own limit (`jobs::LaunchBox`), so the
/// attempt ends here, with a line in the log, and not in the queue's timeout.
/// A cold build of a Dockerfile image (#472) is not part of it: the Launch waits for its build
/// without a worker (`image_wait`).
pub(super) const DEADLINE: Duration = Duration::from_secs(27 * 60);

/// A Launch that cannot go on, for a reason the launcher can read. It is the launch that failed,
/// not the Kitchen, so the queue does not try again.
pub(super) struct Stopped {
    pub(super) exit: Option<i64>,
    pub(super) failure: String,
}

pub(super) enum Failure {
    Stopped(Stopped),
    /// Something unexpected. The queue runs the job again, and every step converges.
    Error(laravel::Error),
}

impl<E: Into<laravel::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Error(error.into())
    }
}

impl Failure {
    /// The same failure, with `tail` after a stop's sentence.
    pub(super) fn then(self, tail: &str) -> Self {
        match self {
            Self::Stopped(Stopped { exit, failure }) => Self::Stopped(Stopped {
                exit,
                failure: failure + tail,
            }),
            error => error,
        }
    }
}

pub(super) fn stop<T>(failure: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Stopped(Stopped {
        exit: None,
        failure: failure.into(),
    }))
}

/// Runs one attempt of a Launch and records how it ended. Returns an error only for a failure
/// worth a second attempt.
pub async fn run(
    job: Job,
    token: Token,
    thread: Option<FirstThread>,
    link_to_hub: Option<bool>,
    update_t3: bool,
) -> laravel::Result<()> {
    attempt(
        job,
        Carried {
            token: &token,
            thread,
            link_to_hub,
            update_t3,
        },
        None,
    )
    .await
}

/// The Launch again, after the build it waited for is done (`image_wait`). It begins from the
/// start, as every attempt does, and finds the image.
pub(super) async fn run_after_wait(job: Job, carried: Carried<'_>, waited: Waiting) -> laravel::Result<()> {
    attempt(job, carried, Some(waited)).await
}

/// What `launch` ended with when it did not fail.
pub(super) enum Launched {
    Done,
    /// The Box's image is being built by the build job of this ID; the Launch waits for it.
    Waits(u64),
}

async fn attempt(job: Job, carried: Carried<'_>, waited: Option<Waiting>) -> laravel::Result<()> {
    // The queue's copy of the job is as old as the dispatch. The row says what happened since:
    // an attempt that was interrupted, or a job that has ended and is delivered again.
    let Some(begun) = jobs::begin(&job).await? else {
        return Ok(());
    };

    let mut log = JobLog::open(&job).withhold_from(PAIRING);
    if begun == Begun::Again && waited.is_none() {
        log.say("The Kitchen was interrupted during this launch. It runs again from the start; what is there is kept.")
            .await?;
    }

    let Carried {
        token,
        thread,
        link_to_hub,
        update_t3,
    } = carried;
    let begun = box_changes::history::launch_begins(&job, update_t3).await;
    let launched = match tokio::time::timeout(
        DEADLINE,
        launch(&job, token, thread.clone(), link_to_hub, update_t3, &mut log),
    )
    .await
    {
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
        Ok(Launched::Done) => {
            log.end(PhaseOutcome::Done).await?;
            // The read after the Launch comes before the job ends, so no next Launch begins from the
            // state before this one.
            box_changes::history::launch_ended(&job, begun, LaunchOutcome::Done).await;
            conclude(&job, End::done()).await
        }
        Ok(Launched::Waits(build)) => {
            let carried = Carried {
                token,
                thread,
                link_to_hub,
                update_t3,
            };
            image_wait::enter(&job, build, waited.map(|waited| waited.since), carried, &mut log).await
        }
        Err(Failure::Stopped(stopped)) => {
            log.end(PhaseOutcome::Failed).await?;
            // The read after the Launch comes before the job ends, so no next Launch begins from the
            // state before this one.
            box_changes::history::launch_ended(&job, begun, LaunchOutcome::Failed).await;
            conclude(&job, End::failed(stopped.exit, stopped.failure)).await
        }
        Err(Failure::Error(error)) => {
            log.say(format!("error: {error}")).await?;
            log.end(PhaseOutcome::Failed).await?;
            box_changes::history::launch_ended(&job, begun, LaunchOutcome::Failed).await;
            Err(error)
        }
    }
}

/// Links the Box into its launcher's T3 hub (#445) when the Launch asked to, or did not say and
/// the hub takes new Boxes. Nothing here fails the Launch: a link that fails, and any error on
/// the way, is one line in the log, and a log that cannot be written is one line in the
/// Kitchen's own log.
async fn link_into_hub(record: &BoxRecord, asked: Option<bool>, log: &mut JobLog) {
    let line = match hub_link_line(record, asked).await {
        Ok(None) => return,
        Ok(Some(line)) => line,
        Err(error) => format!("!! not linked into your T3 hub: {error}"),
    };
    if let Err(error) = log.say(line).await {
        tracing::warn!(r#box = %record.machine, %error, "the Launch's line about the T3 hub was not written");
    }
}

async fn hub_link_line(record: &BoxRecord, asked: Option<bool>) -> laravel::Result<Option<String>> {
    let Some(hub) = T3Hub::first_where(T3Hub::user_id.eq(record.user_id)).await? else {
        return Ok(None);
    };
    if hub.box_id == record.id || !asked.unwrap_or(hub.auto_link) {
        return Ok(None);
    }
    let Some(hub_box) = BoxRecord::find(hub.box_id).await? else {
        return Ok(None);
    };

    Ok(Some(match t3_hub::link(&hub_box, record, hub.access).await? {
        Ok(_) => format!("Linked into your T3 hub {}.", hub_box.machine),
        Err(refusal) => format!(
            "!! not linked into your T3 hub {}: {}",
            hub_box.machine,
            refusal.message()
        ),
    }))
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

async fn launch(
    job: &Job,
    token: &Token,
    thread: Option<FirstThread>,
    link_to_hub: Option<bool>,
    update_t3: bool,
    log: &mut JobLog,
) -> Result<Launched, Failure> {
    let Some(mut record) = BoxRecord::first_where(BoxRecord::machine.eq(&job.machine)).await? else {
        return stop("The Box's record is gone, so there is nothing to launch.");
    };
    if job.user_id != record.user_id {
        return stop("This Box belongs to a different launcher.");
    }
    // A Box for a link is launched by `launch::link`, which gives it none of what follows.
    let Some(target) = record.target()?.launch_target().cloned() else {
        return stop("This Box is for a link, so launch it again from the link's preview.");
    };
    let name = record.name()?;
    let config = laravel::config();
    let settings = config.section::<Launch>();

    // Off unless an operator set the store (#472); a half-set mode stops before anything is made.
    let tool_bundles = match ToolBundles::configured(settings) {
        Ok(bundles) => bundles,
        Err(failure) => return stop(failure),
    };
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
    if let (Some(user), Some(token)) = (&settings.ghcr_pull_user, &settings.ghcr_pull_token) {
        secrets.tell("GHCR_PULL_USER", user);
        secrets.set("GHCR_PULL_TOKEN", token);
        given.push(token.clone());
    }
    secrets.tell("KITCHEN_GIT_CACHE", if settings.git_cache { "1" } else { "0" });
    let for_box = github_token(job, &record, &name, &target, token, &mut secrets, log).await?;
    record.launcher_token |= matches!(for_box.token, BoxGitHubToken::Launcher(_));
    if let Some(host) = github::enterprise_host() {
        secrets.tell("GH_HOST", host);
    }
    // The job's page is for every reader of the repository, and the Box may print a value this
    // Launch does not hand over: one kept back from a reader, or one from an earlier Launch. A
    // value the Kitchen cannot read is one it cannot hide, so the Launch ends here.
    match Redactor::of_box(&record).await {
        Ok(known) => log.redact_known(known),
        Err(error) if redact::undecryptable(&error) => return stop(UNREADABLE_VALUE),
        Err(error) => return Err(error.into()),
    }
    log.redact(secrets.values());

    log.begin(1, "machine").await?;
    let kitchen_setup = kitchen_setup(token, &target, &record.branch, log).await?;
    let mut default_file = DefaultFile {
        token,
        repository: &target.repository,
        read: (kitchen_setup.2 == ReadFrom::DefaultBranch).then(|| kitchen_setup.0.clone()),
    };
    let for_box = with_siblings(
        job,
        &record,
        &name,
        for_box,
        &target,
        token,
        &kitchen_setup,
        &mut default_file,
        &mut secrets,
        log,
    )
    .await?;
    let found = repository_secrets(&for_box, &target.repository, &kitchen_setup.1, &mut secrets, log).await?;
    let secrets_hash =
        repository_image::secrets_hash(found.iter().map(|found| (found.name.as_str(), found.value.as_str())));
    let (stored, from_1password): (Vec<Found>, Vec<Found>) =
        found.into_iter().partition(|found| found.from == GivenFrom::Stored);
    given.extend(stored.into_iter().map(|found| found.value));
    let from_1password: Vec<String> = from_1password.into_iter().map(|found| found.value).collect();
    let state = machine_state(&name, log).await?;
    // A new Machine is a new lifetime of the Box: the last one's capture becomes its archive,
    // with what that Machine was given, before this Launch notes what it gives (#436).
    if state.is_none() {
        archives::end_lifetime(&record).await?;
    }
    // Before anything reaches the Box: its summary removes what it was given, also a value that
    // is replaced or removed later, and its archive's pages hide what came from 1Password.
    given_secrets::remember(name.as_str(), record.created_at, GivenFrom::Stored, &given).await?;
    given_secrets::remember(
        name.as_str(),
        record.created_at,
        GivenFrom::OnePassword,
        &from_1password,
    )
    .await?;
    personal_jot(job, &record, state, &mut secrets, log).await?;
    let chosen = dockerfile_image::choose(
        job,
        token,
        &for_box.repository,
        default_file.text().await?,
        state.is_some().then_some(&record),
        log,
    )
    .await?;
    // A repository whose default branch has `[image]` boots the Dockerfile image and never the
    // Repository image of #395, so no bake runs for it either.
    let dockerfile = !matches!(chosen, Chosen::Legacy);
    let created_from = match &chosen {
        Chosen::Image(image) => image
            .checked
            .as_ref()
            .map(|checked| (image.alias.clone(), checked.fingerprint.clone())),
        _ => None,
    };
    let (from, aliases) = match chosen {
        Chosen::Wait(build) => return Ok(Launched::Waits(build)),
        Chosen::Image(image) => (vec![image], None),
        Chosen::Existing => (vec![FromImage::box_image()], None),
        Chosen::Legacy => images(&for_box, &target.repository, state, log).await?,
    };
    machine(&name, state, &kitchen_setup.1, &from, sc::create, log).await?;
    // A new Machine notes its Dockerfile image, and one from another image notes none: the image
    // of an earlier Machine of the Box is no longer what the Box runs.
    if state.is_none() {
        dockerfile_image::note_created(&record, created_from.as_ref()).await?;
        (record.dockerfile_alias, record.dockerfile_fingerprint) = created_from.unzip();
    }

    log.begin(2, "files").await?;
    send_files(&name, kitchen_setup.0.as_deref(), thread.as_ref(), log).await?;
    if let Some(bundles) = &tool_bundles {
        tool_bundle::deliver(bundles, &name, log).await?;
    }

    let renewal = for_box.offer(&record).await?;
    secrets.set("GH_RENEWAL_SECRET", renewal.as_str());
    log.redact(secrets.values());
    log.begin(3, "secrets").await?;
    let command = format!(
        "{{ bash ~/.kitchen-setup/box/box.sh secrets && echo '== 4. box' && \
         {update}bash ~/.kitchen-setup/box/box.sh {repository} {kind} {number} {proxy_url} {T3_PORT}{branch} && \
         echo '== 5. {PAIRING}' && bash ~/.kitchen-setup/box/box.sh pair; }} 2>&1",
        update = if update_t3 { "KITCHEN_UPDATE_T3=1 " } else { "" },
        branch = record
            .own_branch()?
            .map_or_else(String::new, |branch| format!(" {branch}")),
        repository = target.repository,
        kind = target.kind_word(),
        number = target
            .number()
            .map_or_else(|| "-".to_owned(), |number| number.to_string()),
    );
    let record = pair(job, record, &name, &command, secrets.stdin(), Some(renewal.hash()), log).await?;
    link_into_hub(&record, link_to_hub, log).await;
    let saw = Saw {
        repository: &target.repository,
        id: for_box.repository.id(),
        secrets: &secrets_hash,
        from: kitchen_setup.2,
        token,
    };
    if for_box.access == BoxAccess::Write {
        update!(Job::query().filter(Job::id.eq(job.id)) { by_writer: true }).await?;
        if repository_image::enabled() && !dockerfile {
            refresh_image(&record, saw, aliases, log).await?;
        }
    }

    Ok(Launched::Done)
}

/// Phases 3 to 5: runs `command`, which reads `stdin`, on the Box, and keeps the pairing links it
/// printed for the launcher. `renewal` is the hash of the renewal secret the command hands over.
/// The record, paired now.
pub(super) async fn pair(
    job: &Job,
    record: BoxRecord,
    name: &BoxName,
    command: &str,
    stdin: String,
    renewal: Option<SecretHash>,
    log: &mut JobLog,
) -> Result<BoxRecord, Failure> {
    let mut thread_path = None;
    let exit = stream(
        sc::connect(name, command)?.input(stdin).timeout(25.minutes()),
        log,
        |line| {
            if let Some(path) = pairing::thread_path(line) {
                thread_path = Some(path.to_owned());
            }
        },
    )
    .await?;
    // `== 4. box` follows `box.sh secrets` in the one command, so a Box that reached it says it
    // has written the renewal secret, and the secret before it ends here. The line is the Box's
    // signal and no proof: it arrives in the Box's output (`box_github::handover`). A stream
    // that ended earlier says nothing, and the Box's next renewal proves the secret.
    if let Some(renewal) = renewal
        && log.phase_number().is_some_and(|phase| phase >= 4)
    {
        box_github::proved(&renewal).await?;
    }
    let machine = sc::machines()
        .await
        .ok()
        .and_then(|machines| machines.into_iter().find(|machine| machine.name == name.as_str()));
    let hostname = machine.as_ref().and_then(boxes::t3_hostname).map(str::to_owned);
    if let Some(machine) = &machine {
        let address = machine.private_ip.as_deref().unwrap_or("its private address");
        log.say(match (&hostname, boxes::public_hostname(machine)) {
            (Some(hostname), _) => format!(
                "The Box's T3 is at https://{hostname}, and a port it opens at https://<port>-{hostname}, on the \
                 tenant's network."
            ),
            (None, Some(public)) => format!(
                "The Box has the hostname {public}, but it was created before T3's port was its default port, so \
                 its links are on its private address, {address}, on the tenant's network. Deleting the Box and \
                 launching it again puts T3 on its hostname."
            ),
            (None, None) => format!(
                "The Box has no public hostname: the Launch Project has no Project Domain. Its links are on its \
                 private address, {address}, on the tenant's network."
            ),
        })
        .await?;
    }
    let links = PairingLinks::find(
        thread_path.as_deref(),
        log.withheld().iter().map(String::as_str),
        machine.as_ref().and_then(boxes::t3_origin).as_deref(),
    )
    .map(|links| PairingLinks { hostname, ..links });
    match (exit, links) {
        (Some(0), Some(links)) => {
            crate::actions::t3::forget(&record.machine).await?;
            pairing::keep(job.id, &links).await?;
            let mut record = record;
            update!(record {
                paired_at: laravel::now()
            })
            .await?;

            Ok(record)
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

/// Phase 2: the Box files of this release, the newest release of each tool as the upstream refresh
/// last found it, and the repository's `kitchen-setup.toml` beside them.
pub(super) async fn send_files(
    name: &BoxName,
    kitchen_setup: Option<&str>,
    thread: Option<&FirstThread>,
    log: &mut JobLog,
) -> Result<(), Failure> {
    let latest = box_changes::latest::Table::read().await?.render();
    let archive = box_files_archive(kitchen_setup, thread, &latest)?;
    // A Launch without a first thread leaves the last one's files, so a relaunch keeps that thread.
    let old_thread = if thread.is_some() {
        " ~/.kitchen-setup/thread"
    } else {
        ""
    };
    let sent = run_logged(
        sc::connect(
            name,
            &format!(
                "mkdir -p ~/.kitchen-setup && rm -rf ~/.kitchen-setup/kitchen-setup.toml ~/.kitchen-setup/latest.tsv ~/.kitchen-setup/tool-bundle{old_thread} && \
                 tar -x -C ~/.kitchen-setup"
            ),
        )?
        .input(archive)
        .timeout(2.minutes()),
        log,
    )
    .await?;
    if sent != Some(0) {
        return stop("The Box files could not be sent to the Box.");
    }

    Ok(())
}

async fn personal_jot(
    job: &Job,
    record: &BoxRecord,
    state: Option<MachineState>,
    secrets: &mut BoxSecrets,
    log: &mut JobLog,
) -> Result<(), Failure> {
    let token = match crate::actions::jot::for_launcher(record.user_id).await {
        Ok(Some(token)) => token,
        Ok(None) => return Ok(()),
        Err(error) if redact::undecryptable(&error) => {
            return stop("The Kitchen cannot decrypt your jot token. Replace it or remove it on the Jot page.");
        }
        Err(error) => return Err(error.into()),
    };

    // Someone with an earlier shell or pairing link may still reach a shared Box.
    if record.audience().admits_others() {
        if box_github::held_a_secret(record) || state.is_some() {
            log.say("jot: this Box was shared. Only a new Box can receive a personal jot token.")
                .await?;
            return Ok(());
        }
        jobs::keep_for_launcher(job).await?;
        update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
            personal_jot: true
        })
        .await?;
    }

    secrets.set("KITCHEN_JOT_TOKEN", &token);
    log.redact(secrets.values());
    given_secrets::remember(&record.machine, record.created_at, GivenFrom::Jot, &[token]).await?;
    Ok(())
}

/// The Box's GitHub token: the Kitchen's own installation token for the Box's repository, at
/// what the launcher may do there. Without it the Launch stops: in `app` mode a Box never gets
/// the launcher's token in its place. In `launcher` mode a Box its launcher alone can reach gets
/// the launcher's own token from their grant ([`box_token_for`]).
async fn github_token(
    job: &Job,
    record: &BoxRecord,
    name: &BoxName,
    target: &LaunchTarget,
    token: &Token,
    secrets: &mut BoxSecrets,
    log: &mut JobLog,
) -> Result<ForBox, Failure> {
    let Some(launcher) = User::find(record.user_id).await? else {
        return stop("The Box's launcher is gone, so there is nothing to launch.");
    };
    let hands = box_token_for(record, name, &target.repository, log).await?;
    let for_box = match box_github::for_launch(&launcher, token, &target.repository, hands).await {
        // The App's secrets and the grant are `Encrypted` too, and they are read before any
        // value of the Box.
        Err(error) if redact::undecryptable(&error) => return stop(UNREADABLE_VALUE),
        answered => answered?,
    };
    match for_box {
        Ok(for_box) => {
            match &for_box.token {
                BoxGitHubToken::Installation(_) => {
                    log.say(format!(
                        "github: the Kitchen's GitHub App token for {}, {} access",
                        target.repository,
                        match for_box.access {
                            BoxAccess::Write => "write",
                            BoxAccess::Read => "read",
                        }
                    ))
                    .await?;
                }
                BoxGitHubToken::Launcher(_) => {
                    // Before a word about the token is in the log: from here on the Box, this
                    // job and its log are the launcher's alone.
                    jobs::keep_for_launcher(job).await?;
                    box_github::note_launcher_token(record).await?;
                    log.say(format!(
                        "github: {login}'s own GitHub token. The Box acts as {login} on every repository {login} \
                         can reach where the Kitchen's GitHub App is installed.",
                        login = launcher.login
                    ))
                    .await?;
                }
            }
            if let Some(read_only) = &for_box.read_only {
                log.say(read_only.line(&launcher.login, &target.repository)).await?;
            }
            for_box.hand_over(&launcher, secrets);
            Ok(for_box)
        }
        Err(refused) => {
            log.say(format!("!! {refused}")).await?;
            stop(format!("{refused} Nothing was created or changed."))
        }
    }
}

/// Which token this Launch hands the Box. In `launcher` mode the launcher's own, unless the Box
/// exists and others could reach it: a shared Box never becomes its launcher's alone, because
/// who could write to its repository may keep an open terminal or a copied renewal secret. That
/// Box keeps the App's token, with one line in the log; a new Box gets the launcher's.
async fn box_token_for(
    record: &BoxRecord,
    name: &BoxName,
    repository: &Repository,
    log: &mut JobLog,
) -> Result<BoxTokenMode, Failure> {
    let mode = BoxTokenMode::now();
    if mode == BoxTokenMode::App || !record.audience().admits_others() {
        return Ok(mode);
    }
    if box_github::held_a_secret(record) || has_a_machine(name).await? {
        log.say(format!(
            "github: {name} keeps the Kitchen's GitHub App token for {repository}: it was made with that token, and \
             everyone who can write to {repository} could reach it. Delete the Box and launch again to give it your \
             own GitHub token."
        ))
        .await?;
        return Ok(BoxTokenMode::App);
    }

    Ok(BoxTokenMode::Launcher)
}

/// The audience of a Box is fixed when the Box is made (`with_siblings`).
const AUDIENCE_IS_FIXED: &str = "its kitchen-setup.toml asks for a GitHub token that also reaches sibling repositories, and this Box \
    was made without one. A Box with such a token is its launcher's alone, and everyone who can write to \
    the Box's repository could already reach this Box: they may keep an open terminal or a copy of its \
    renewal secret, and they may not be allowed to use the sibling repositories. Delete the Box and \
    launch again: the new Box is its launcher's alone from the start. Nothing was created or changed.";

/// Which branch a Launch's `kitchen-setup.toml` came from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadFrom {
    DefaultBranch,
    /// A branch that anyone who can push to the repository may have made.
    AnotherBranch,
}

/// The Box's token when the Launch asks for sibling repositories: one more token of the App,
/// which also reaches the siblings the launcher may use, in the place of the one `github_token`
/// minted. A Launch that asks for none gets back the token it has and nothing else happens.
///
/// It runs in phase 1 before anything of the Box is touched, because it can stop the Launch.
/// The sibling names that count are those the launched branch's file and the default branch's
/// file both name: a branch alone must not decide what a launcher's token reaches. They are what
/// the Box's record keeps, and what makes the Box its launcher's alone.
///
/// A Box's audience is fixed when the Box is made. A Box that exists and is not its launcher's
/// alone gets no sibling token: who can write to its repository could reach it, and may hold an
/// open terminal or a copied renewal secret. It exists when its record ever held a renewal
/// secret or a Machine of its name is in the Launch Project. A record alone, as after a Launch
/// that stopped before the Machine, is a Box nobody but its launcher could reach.
#[allow(clippy::too_many_arguments)]
async fn with_siblings(
    job: &Job,
    record: &BoxRecord,
    name: &BoxName,
    for_box: ForBox,
    target: &LaunchTarget,
    token: &Token,
    read: &(Option<String>, KitchenSetup, ReadFrom),
    default_file: &mut DefaultFile<'_>,
    secrets: &mut BoxSecrets,
    log: &mut JobLog,
) -> Result<ForBox, Failure> {
    let (_, setup, from) = read;
    let repository = &target.repository;
    box_github::note_packages(record, setup.packages).await?;
    if let BoxGitHubToken::Launcher(_) = for_box.token {
        if !setup.siblings.is_empty() {
            log.say(
                "github: the sibling repositories of kitchen-setup.toml are not asked for: the Box holds its \
                 launcher's own GitHub token, which reaches them where the Kitchen's GitHub App is installed.",
            )
            .await?;
        }
        return Ok(for_box);
    }
    let asked = if setup.siblings.is_empty() || *from == ReadFrom::DefaultBranch {
        setup.siblings.clone()
    } else {
        let (asked, alone) = setup
            .siblings
            .also_in(&siblings_on_the_default_branch(default_file.text().await?));
        if !alone.is_empty() {
            let names: Vec<&str> = alone.iter().map(SiblingName::as_str).collect();
            log.say(format!(
                "github: the token is not asked to reach {}. kitchen-setup.toml on the default branch does \
                 not name {}, and a sibling repository counts only when the default branch's file names it \
                 too.",
                names.join(", "),
                if names.len() == 1 { "it" } else { "them" },
            ))
            .await?;
        }
        asked
    };
    if asked.is_empty() {
        // A Box that asked once keeps a list, an empty one now, and stays its launcher's alone.
        if record.github_siblings.is_some() {
            box_github::note_asked(record, &asked).await?;
        }
        if setup.packages == Packages::Default {
            packages_line(&for_box, repository, log).await?;
            return Ok(for_box);
        }
        // The token `github_token` minted asked for packages by default; the file says otherwise.
        let again = match for_box.reaching(token, repository, &asked, setup.packages).await {
            Err(error) if redact::undecryptable(&error) => return stop(UNREADABLE_VALUE),
            answered => answered?,
        };
        return match again {
            Ok(for_box) => {
                for_box.hand_over_instead(secrets);
                log.redact(secrets.values());
                Ok(for_box)
            }
            Err(refused) => {
                log.say(format!("!! {refused}")).await?;
                stop(format!("{refused} Nothing was created or changed."))
            }
        };
    }

    if record.audience().admits_others() && (box_github::held_a_secret(record) || has_a_machine(name).await?) {
        let refused = format!("{name} is a Box of {repository}: {AUDIENCE_IS_FIXED}");
        log.say(format!("!! {refused}")).await?;
        return stop(refused);
    }
    // Before a word about the siblings is in the log: from here on the Box, this job and its log
    // are the launcher's alone.
    jobs::keep_for_launcher(job).await?;
    box_github::note_asked(record, &asked).await?;
    let wider = match for_box.reaching(token, repository, &asked, setup.packages).await {
        Err(error) if redact::undecryptable(&error) => return stop(UNREADABLE_VALUE),
        answered => answered?,
    };
    match wider {
        Ok(for_box) => {
            if let Some(siblings) = for_box.token.siblings() {
                for line in siblings.launch_lines(for_box.access, repository.owner()) {
                    log.say(line).await?;
                }
            }
            if setup.packages == Packages::Default {
                packages_line(&for_box, repository, log).await?;
            }
            for_box.hand_over_instead(secrets);
            log.redact(secrets.values());
            Ok(for_box)
        }
        Err(refused) => {
            log.say(format!("!! {refused}")).await?;
            stop(format!("{refused} Nothing was created or changed."))
        }
    }
}

/// A line for a token that asked for packages by default and did not get them: the App's
/// installation has not granted `packages: read`, so the Box pulls no private container image
/// of the owner. A token that has them, or a file that said `packages`, gets no line.
async fn packages_line(for_box: &ForBox, repository: &Repository, log: &mut JobLog) -> Result<(), Failure> {
    if let BoxGitHubToken::Installation(token) = &for_box.token
        && !token.packages
    {
        log.say(format!(
            "github: the token reads no container packages: the Kitchen's GitHub App installation on {} has not \
             granted packages: read",
            repository.owner()
        ))
        .await?;
    }

    Ok(())
}

/// The sibling repositories `kitchen-setup.toml` on the default branch names. A file that is not
/// there, or that is refused, names none. What it leaves out is not logged: this read only checks
/// names, and the log already warns of what the file the Launch reads leaves out.
fn siblings_on_the_default_branch(text: Option<&str>) -> Siblings {
    text.and_then(|text| KitchenSetup::parse_branch(text).ok())
        .map(|read| read.setup.siblings)
        .unwrap_or_default()
}

/// The default branch's `kitchen-setup.toml`, read from GitHub at most once per Launch: the
/// sibling check and the Dockerfile image (#472) both ask. A Launch that read its file from the
/// default branch starts with it.
pub(super) struct DefaultFile<'a> {
    token: &'a Token,
    repository: &'a Repository,
    read: Option<Option<String>>,
}

impl DefaultFile<'_> {
    async fn text(&mut self) -> laravel::Result<Option<&str>> {
        if self.read.is_none() {
            self.read = Some(github::file(self.token, self.repository, "kitchen-setup.toml", None).await?);
        }

        Ok(self.read.as_ref().and_then(Option::as_deref))
    }
}

async fn has_a_machine(name: &BoxName) -> laravel::Result<bool> {
    Ok(sc::machines()
        .await?
        .iter()
        .any(|machine| machine.name == name.as_str()))
}

/// The repository's `kitchen-setup.toml` on the Launch's branch, else on the default branch: its
/// text, to send to the Box, what the Kitchen reads of it, and which of the two it came from.
async fn kitchen_setup(
    token: &Token,
    target: &LaunchTarget,
    branch: &str,
    log: &mut JobLog,
) -> Result<(Option<String>, KitchenSetup, ReadFrom), Failure> {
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
        return Ok((None, KitchenSetup::default(), ReadFrom::DefaultBranch));
    };
    log.say(format!("kitchen-setup.toml: from {on}")).await?;

    match KitchenSetup::parse_branch(&text) {
        Ok(read) => {
            for left_out in &read.left_out {
                log.say(left_out.to_string()).await?;
            }
            Ok((
                Some(text),
                read.setup,
                match (branch, target.kind) {
                    // A repository's Box is launched on the default branch `launch::check` found.
                    (None, _) | (_, TargetKind::Repository) => ReadFrom::DefaultBranch,
                    (Some(_), _) => ReadFrom::AnotherBranch,
                },
            ))
        }
        Err(error) => {
            log.say(error.to_string()).await?;
            stop(format!(
                "{repository}'s kitchen-setup.toml on {on} is refused: {}. Nothing was created or changed.",
                error.reason()
            ))
        }
    }
}

/// The secrets `kitchen-setup.toml` asks for that have a value in the repository the Box's token
/// is for, or in its item in the Kitchen's 1Password vault, added to what the Box gets, and
/// returned. A launcher who cannot write to the repository gets none of them, and the log says
/// which. A required one without a value stops the Launch here, before the Machine, and says why
/// 1Password gave none.
pub(super) async fn repository_secrets(
    for_box: &ForBox,
    repository: &Repository,
    setup: &KitchenSetup,
    secrets: &mut BoxSecrets,
    log: &mut JobLog,
) -> Result<Vec<Found>, Failure> {
    let found = repository_secrets::for_launch(&for_box.repository, for_box.access, &setup.secrets).await?;
    for value in &found.values {
        secrets.set(value.name.as_str(), &value.value);
        let source = if value.from == GivenFrom::OnePassword {
            ", from 1Password"
        } else {
            ""
        };
        log.say(format!("secret {}: set{source}", value.name)).await?;
    }
    log.redact(secrets.values());
    if !found.withheld.is_empty() {
        // No other part of the Kitchen knows a value from 1Password, and the Box may print one an
        // earlier Launch gave it.
        log.redact(found.withheld.iter().map(|withheld| withheld.value.as_str()));
        let names: Vec<&str> = found.withheld.iter().map(|withheld| withheld.name.as_str()).collect();
        log.say(format!(
            "secret{} {}: not handed to the Box. That takes write access to {repository}, which the launcher does not have.",
            if names.len() == 1 { "" } else { "s" },
            names.join(", "),
        ))
        .await?;
    }
    for missing in &found.missing {
        let what = if missing.ask.required {
            "required, and it has no value"
        } else {
            "optional, and it has no value, so the Box goes without it"
        };
        let name = missing.ask.name.as_str();
        log.say(match &missing.lacks {
            None => format!("secret {name}: {what}"),
            Some(lacks) => format!("secret {name}: {what}. {}", lacks.why(&for_box.repository, name)),
        })
        .await?;
    }

    let missing: Vec<&Missing> = found.missing_required().collect();
    if missing.is_empty() {
        return Ok(found.values);
    }
    let names: Vec<&str> = missing.iter().map(|missing| missing.ask.name.as_str()).collect();
    // Rows from before the Kitchen stored GitHub's repository id are under the name and nobody's
    // (#338). The launcher learns that one exists, not its value and not who set it.
    let waiting = repository_secrets::waiting_under(for_box.repository.repository()).await?;
    let waits = if names.iter().any(|name| waiting.iter().any(|waiting| waiting == name)) {
        " A value from before the Kitchen's update is kept under this repository's name and waits for an operator of the Kitchen to place it."
    } else {
        ""
    };
    let mut whys: Vec<String> = missing
        .iter()
        .filter_map(|missing| {
            let lacks = missing.lacks.as_ref()?;
            Some(format!(
                " {}",
                lacks.why(&for_box.repository, missing.ask.name.as_str())
            ))
        })
        .collect();
    whys.dedup();
    let url = repository_secrets::page_url(repository);
    let set = if missing
        .iter()
        .any(|missing| missing.lacks.as_ref().is_some_and(Lacks::is_unanswered))
    {
        format!(" Launch again when 1Password answers, or an admin of the repository sets a value at {url}.")
    } else if whys.is_empty() {
        format!(" An admin of the repository sets it at {url}.")
    } else {
        format!(" An admin of the repository sets it at {url}, or it is set in the Kitchen's 1Password vault.")
    };
    stop(format!(
        "{repository} needs the secret{} {}, which has no value.{waits}{}{set} Nothing was created or changed.",
        if names.len() == 1 { "" } else { "s" },
        names.join(", "),
        whys.concat(),
    ))
}

pub(super) async fn machine_state(name: &BoxName, log: &mut JobLog) -> Result<Option<MachineState>, Failure> {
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

    Ok(machines
        .iter()
        .find(|machine| machine.name == name.as_str())
        .map(|machine| machine.state))
}

/// An image a Machine is created from.
pub(super) struct FromImage {
    alias: String,
    /// A Repository image as the Launch checked it. `None` for the Box image.
    checked: Option<Checked>,
}

/// A Repository image's build, or a Dockerfile image's alias, and the full fingerprint its alias
/// named when the Launch checked it. The Machine is created from the fingerprint, which never
/// moves: a bake can move the alias between the check and the create, to an image nobody checked.
struct Checked {
    /// What the log calls it, such as `Repository image <build>`.
    what: String,
    fingerprint: String,
}

impl FromImage {
    /// The Box image, `kitchen-box-latest` unless the operator named another.
    pub(super) fn box_image() -> Self {
        Self {
            alias: laravel::config().section::<Launch>().box_image.clone(),
            checked: None,
        }
    }

    /// The verified Dockerfile image of #472, by its fingerprint.
    pub(super) fn dockerfile(alias: String, fingerprint: String) -> Self {
        Self {
            checked: Some(Checked {
                what: format!("Dockerfile image {fingerprint}"),
                fingerprint,
            }),
            alias,
        }
    }

    /// What `sc create --image` gets.
    fn source(&self) -> &str {
        self.checked
            .as_ref()
            .map_or(&self.alias, |checked| &checked.fingerprint)
    }

    pub(super) fn alias(&self) -> &str {
        &self.alias
    }
}

/// What a new Box is created from, in order: the repository's image when this Launch hands the
/// Box the Repository secrets the image may hold and its token reaches every sibling the image
/// holds a clone of, then the Box image. A Box that exists is created from nothing. With them, the
/// image aliases when they were read.
async fn images(
    for_box: &ForBox,
    repository: &Repository,
    state: Option<MachineState>,
    log: &mut JobLog,
) -> Result<(Vec<FromImage>, Option<Vec<ImageAlias>>), Failure> {
    let mut from = vec![FromImage::box_image()];
    if state.is_some() || for_box.access != BoxAccess::Write || !repository_image::enabled() {
        return Ok((from, None));
    }
    let aliases = match sc::image_aliases().await {
        Ok(aliases) => aliases,
        Err(error) => {
            let Some(failed) = error.downcast_ref::<ScFailed>() else {
                return Err(error.into());
            };
            log.say(format!("{}, so the Box starts from the Box image", failed.what))
                .await?;
            return Ok((from, None));
        }
    };
    // A launcher's own token is said to reach no sibling: an image that holds one is not taken.
    let reached: Vec<String> = for_box
        .token
        .siblings()
        .into_iter()
        .flat_map(|siblings| siblings.reached().map(ToString::to_string))
        .collect();
    match repository_image::choose(&aliases, repository, for_box.repository.id(), &reached) {
        Choice::Image(image) => {
            let Some(fingerprint) = aliases
                .iter()
                .find(|found| found.name == image.alias)
                .map(|found| found.fingerprint.to_ascii_lowercase())
            else {
                log.say(format!(
                    "{} has no fingerprint, so the Box starts from the Box image",
                    image.alias
                ))
                .await?;
                return Ok((from, Some(aliases)));
            };
            from.insert(
                0,
                FromImage {
                    alias: image.alias,
                    checked: Some(Checked {
                        what: format!("Repository image {}", image.build),
                        fingerprint,
                    }),
                },
            )
        }
        Choice::BoxImage(Some(why)) => log.say(why).await?,
        Choice::BoxImage(None) => {}
    }

    Ok((from, Some(aliases)))
}

/// What a writer's Launch saw that a Repository image records.
struct Saw<'a> {
    repository: &'a Repository,
    /// GitHub's id of the repository, from this Launch's one answer.
    id: u64,
    /// The hash of the Repository secrets this Launch handed.
    secrets: &'a str,
    /// Where this Launch's `kitchen-setup.toml` came from. A bake reads the default branch's, so
    /// only a Launch that read it too can tell from its secrets and its files that the image is
    /// stale. Another branch may ask for other secrets, and every Launch of it would bake again.
    from: ReadFrom,
    token: &'a Token,
}

/// After a writer's Launch: a bake when the repository's image is missing, or stale against what
/// this Launch saw. A Launch that went well stays so: what fails here is a line in its log.
async fn refresh_image(
    record: &BoxRecord,
    saw: Saw<'_>,
    aliases: Option<Vec<ImageAlias>>,
    log: &mut JobLog,
) -> laravel::Result<()> {
    let alias = repository_image::alias_of(saw.repository);
    let why = match outdated(&saw, aliases).await {
        Ok(None) => {
            log.say(format!("Repository image {alias}: up to date")).await?;
            return Ok(());
        }
        Ok(Some(why)) => why,
        Err(error) => {
            tracing::warn!(repository = %saw.repository, %error, "a Launch could not tell whether the Repository image is up to date");
            log.say(format!(
                "Repository image {alias}: the Kitchen could not tell whether it is up to date"
            ))
            .await?;
            return Ok(());
        }
    };
    let Some(launcher) = User::find(record.user_id).await? else {
        return Ok(());
    };
    match repository_image::bake(saw.repository, &launcher).await {
        Ok(Some(bake)) => {
            log.say(format!(
                "Repository image {alias}: {why}, so the Kitchen bakes it again (job {})",
                bake.id
            ))
            .await?
        }
        Ok(None) => {
            log.say(format!("Repository image {alias}: {why}; a bake of it is under way"))
                .await?
        }
        Err(error) => {
            tracing::warn!(repository = %saw.repository, %error, "a Launch could not start a bake");
            log.say(format!(
                "Repository image {alias}: {why}, and the Kitchen could not start a bake"
            ))
            .await?;
        }
    }

    Ok(())
}

/// Why the repository's image needs a bake after this Launch, `None` when it does not. The files
/// on the default branch are read only when nothing else already says so.
async fn outdated(saw: &Saw<'_>, aliases: Option<Vec<ImageAlias>>) -> laravel::Result<Option<&'static str>> {
    let aliases = match aliases {
        Some(aliases) => aliases,
        None => sc::image_aliases().await?,
    };
    let on_the_default_branch = saw.from == ReadFrom::DefaultBranch;
    let secrets = on_the_default_branch.then_some(saw.secrets);
    let image = match repository_image::recorded(&aliases, saw.repository, saw.id, secrets) {
        Ok(image) => image,
        Err(outdated) => return Ok(Some(outdated.why())),
    };
    if !on_the_default_branch {
        return Ok(None);
    }
    let kitchen_setup = github::file(saw.token, saw.repository, "kitchen-setup.toml", None).await?;
    let mise = github::file(saw.token, saw.repository, "mise.toml", None).await?;
    if repository_image::setup_hash(kitchen_setup.as_deref(), mise.as_deref()) != image.setup {
        return Ok(Some(
            "kitchen-setup.toml or mise.toml changed on the default branch since its bake",
        ));
    }

    Ok(None)
}

/// How the Machine is created: `sc::create`, or for a Box for a link the create that mounts no
/// shared volume.
pub(super) type Create = fn(&BoxName, &str, HostAccess) -> laravel::Result<Process>;

/// Phase 1: the Box's Machine exists, runs and answers.
pub(super) async fn machine(
    name: &BoxName,
    state: Option<MachineState>,
    setup: &KitchenSetup,
    from: &[FromImage],
    with: Create,
    log: &mut JobLog,
) -> Result<(), Failure> {
    match state {
        Some(MachineState::Running) => {
            log.say("exists").await?;
            log.outcome(PhaseOutcome::Already);
        }
        Some(MachineState::Stopped) => {
            log.say("exists, stopped").await?;
            if run_logged(sc::start(name)?, log).await? != Some(0) {
                return stop("The Box's Machine could not be started.");
            }
            sc::note(name.as_str(), Some(MachineState::Running)).await;
            log.say("started").await?;
        }
        None => create(name, setup, from, with, log).await?,
    }

    answer(name).await
}

/// Creates the Machine from the first image of `from` that makes one, each with the host access
/// `kitchen-setup.toml` asks for, and then with less where it allows that.
pub(super) async fn create(
    name: &BoxName,
    setup: &KitchenSetup,
    from: &[FromImage],
    with: Create,
    log: &mut JobLog,
) -> Result<(), Failure> {
    let attempts = setup.features.host_access();
    for (tried, image) in from.iter().enumerate() {
        if tried > 0 {
            log.say(format!(
                "!! no Box from the Repository image; the next try is from {}",
                image.alias
            ))
            .await?;
        }
        for (index, access) in attempts.iter().enumerate() {
            if index > 0 {
                log.say("!! that failed; kitchen-setup.toml does not require all of it, so the next try asks for less")
                    .await?;
            }
            log.say(format!(
                "creating from {}{}{}{}{}",
                image.alias,
                image
                    .checked
                    .as_ref()
                    .map_or_else(String::new, |checked| format!(" ({})", checked.what)),
                if access.nesting { ", with nesting" } else { "" },
                if access.kvm { ", with /dev/kvm" } else { "" },
                if access.vsock { ", with vsock and vhost-net" } else { "" },
            ))
            .await?;
            if run_logged(with(name, image.source(), *access)?, log).await? == Some(0) {
                return Ok(());
            }
        }
    }

    let box_image = FromImage::box_image();
    if let Some(image) = from.last().filter(|image| image.alias != box_image.alias) {
        return stop(format!(
            "The Box's Machine could not be created from the image {}. The Launch does not fall back to another image.",
            image.alias
        ));
    }
    let image = &box_image.alias;
    stop(format!(
        "The Box's Machine could not be created from the image {image}. `mise run image:box:build-in-project` and `image:box:promote` make that image in the Launch Project."
    ))
}

/// Waits until a Machine that was just created or started answers `sc connect`.
pub(super) async fn answer(name: &BoxName) -> Result<(), Failure> {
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
pub(super) async fn run_logged(process: Process, log: &mut JobLog) -> Result<Option<i32>, Failure> {
    stream(process, log, |_| {}).await
}

/// Runs a command and writes its output to the log as it arrives, both streams. `seen` gets each
/// stored line. Returns the exit code, or `None` when the command was stopped or ran out of
/// time. Never the output: after the pairing begins it holds a token.
pub(super) async fn stream(
    process: Process,
    log: &mut JobLog,
    mut seen: impl FnMut(&str),
) -> Result<Option<i32>, Failure> {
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
