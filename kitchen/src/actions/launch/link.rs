//! The Launch of a Box for a link (#613, `docs/adr/0008-link-boxes.md`). A stranger's text drives
//! such a Box, so it gets the model proxy key of its own, a read secret for `/api/link/read` and a
//! git identity, and nothing else: no GitHub token, no Repository secret, no jot token, no
//! pull token and no shared volume. None of the repository path runs for it.

use laravel::model::{create, update};
use laravel::{db, str};
use sha2::{Digest, Sha256};

use super::run::{
    self, DEADLINE, Failure, FromImage, PAIRING, Stopped, conclude, machine, machine_state, pair, send_files, stop,
};
use super::tool_bundle::{self, ToolBundles};
use super::{BoxName, BoxSecrets, FirstThread, InvalidBoxName, KitchenSetup, LINK_KIND, LinkTarget, Target, another};
use crate::actions::boxes::{Audience, T3_PORT};
use crate::actions::job_log::JobLog;
use crate::actions::jobs::{self, Begun, End, Start};
use crate::actions::links::drafts;
use crate::actions::links::material;
use crate::actions::membership::{self, Standing};
use crate::actions::redact::{self, Redactor};
use crate::actions::{archives, box_changes, given_secrets, sc};
use crate::config::launch::Launch;
use crate::jobs::LaunchLinkBox;
use crate::models::{BoxRecord, GivenFrom, Job, JobKind, LaunchOutcome, LinkDraft, PhaseOutcome, User};

/// The title of the Box's first thread when the preview has none.
const DEFAULT_TITLE: &str = "An X post";
const DEFAULT_WEB_TITLE: &str = "An article";
const TITLE_CHARS: usize = 80;
/// Where a Box for a link asks for more of its source.
const READ_PATH: &str = "/api/link/read";

/// Why a draft was not launched, a sentence for the page.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkRefused {
    #[error(
        "An operator must set KITCHEN_LINK_PROXY_API_KEY, the model proxy key of the Boxes for links, before a link can launch."
    )]
    NoKey,
    #[error("An operator must set KITCHEN_PROXY_URL, the model proxy, before a link can launch.")]
    NoProxy,
    #[error("You are no longer admitted to this Kitchen.")]
    NotAdmitted,
    #[error("The draft's link is not one the Kitchen can launch.")]
    UnknownLink,
    #[error(transparent)]
    Name(#[from] InvalidBoxName),
    #[error("Every Box name for this link is taken.")]
    NoName,
}

/// The configured key and proxy, or why no link launches.
fn proxy(settings: &Launch) -> Result<(&str, &str), LinkRefused> {
    fn given(value: &Option<String>) -> Option<&str> {
        value.as_deref().filter(|value| !value.trim().is_empty())
    }
    let key = given(&settings.link_proxy_api_key).ok_or(LinkRefused::NoKey)?;
    let url = given(&settings.proxy_url).ok_or(LinkRefused::NoProxy)?;

    Ok((url, key))
}

/// The job of a draft's Launch, and whether this request started it.
#[derive(Debug, Clone)]
pub struct LinkLaunch {
    pub job: Job,
    pub started: bool,
}

/// Launches the Box for the person's draft: their Box for the link, else a new one. The draft is
/// gone once the job is queued. A Box that has an unfinished job answers with that job, and the
/// draft stays.
pub async fn start(user: &User, draft: &LinkDraft) -> laravel::Result<Result<LinkLaunch, LinkRefused>> {
    let config = laravel::config();
    let settings = config.section::<Launch>();
    if let Err(refused) = proxy(settings) {
        return Ok(Err(refused));
    }
    if !matches!(membership::standing(user).await?, Standing::Served) {
        return Ok(Err(LinkRefused::NotAdmitted));
    }
    let Some(target) = LinkTarget::stored(&draft.url) else {
        return Ok(Err(LinkRefused::UnknownLink));
    };

    let title = title_of(draft);
    let record = match claim(user, &target, &title).await? {
        Ok(record) => record,
        Err(refused) => return Ok(Err(refused)),
    };
    let name = record.name()?;
    let job = match jobs::start(JobKind::Launch, &name, "", "", user, Audience::LauncherAlone).await? {
        Start::Started(job) => job,
        Start::Busy(job) => return Ok(Ok(LinkLaunch { job, started: false })),
    };

    let at = laravel::time::Timestamp::from(laravel::now()).to_string();
    let source = material::frame(target.url().as_str(), &at, &material::of_content(&draft.thread.0));
    let queued = async {
        update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
            title: Some(title.clone()),
            launched_at: laravel::now(),
        })
        .await?;
        LaunchLinkBox {
            job: job.clone(),
            thread: FirstThread {
                message: draft.prompt.clone(),
                title: Some(title),
                model: Some(settings.link_box_model.trim())
                    .filter(|model| !model.is_empty())
                    .map(str::to_owned),
                source: Some(source.as_str().to_owned()),
            },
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
    drafts::remove(user, draft.id).await?;

    Ok(Ok(LinkLaunch { job, started: true }))
}

/// The unfinished job of the person's Box for the link `url`: a Launch takes the draft, so a
/// retry of a launch whose answer was lost finds its job here.
pub async fn under_way(user: &User, url: &str) -> laravel::Result<Option<Job>> {
    let Some(record) = BoxRecord::first_where(BoxRecord::user_id.eq(user.id) & BoxRecord::link_url.eq(url)).await?
    else {
        return Ok(None);
    };
    Ok(jobs::unfinished(&record.machine)
        .await?
        .filter(|job| job.kind == JobKind::Launch))
}

/// The draft's title on one line, or the default.
fn title_of(draft: &LinkDraft) -> String {
    let title: String = draft
        .title
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_CHARS)
        .collect();

    if !title.is_empty() {
        title
    } else if draft.source == "web" {
        DEFAULT_WEB_TITLE.to_owned()
    } else {
        DEFAULT_TITLE.to_owned()
    }
}

/// The person's Box for the link, found by the link and never by a name, else a new record under
/// the first free name: `<login>-x-<id>`, then `-i<n>`, when another target holds it.
async fn claim(user: &User, target: &LinkTarget, title: &str) -> laravel::Result<Result<BoxRecord, LinkRefused>> {
    let url = target.url().as_str();
    let first = match BoxName::of_link(&user.login, target) {
        Ok(first) => first,
        Err(error) => return Ok(Err(error.into())),
    };
    for _ in 0..5 {
        if let Some(record) =
            BoxRecord::first_where(BoxRecord::user_id.eq(user.id) & BoxRecord::link_url.eq(url)).await?
        {
            return Ok(Ok(record));
        }
        let taken = BoxRecord::query()
            .filter(BoxRecord::machine.eq(first.as_str()))
            .exists()
            .await?;
        let (name, instance) = if taken {
            match another::free(&first, 2).await? {
                Ok((name, instance)) => (name, Some(instance)),
                Err(_) => return Ok(Err(LinkRefused::NoName)),
            }
        } else {
            (first.clone(), None)
        };
        let created = create!(BoxRecord {
            machine: name.as_str(),
            user_id: user.id,
            owner: "",
            repo: "",
            kind: LINK_KIND,
            number: None::<u64>,
            branch: "",
            title: Some(title.to_owned()),
            launched_at: laravel::now(),
            instance: instance,
            link_url: Some(url.to_owned()),
        })
        .await;
        match created {
            Ok(record) => return Ok(Ok(record)),
            // Another launch took the name, or made this link's Box, meanwhile.
            Err(error) if db::is_unique_violation(&error) => {}
            Err(error) => return Err(error),
        }
    }

    Ok(Err(LinkRefused::NoName))
}

/// Runs one attempt of the Launch and records how it ended, as `run::run` does for a
/// repository's.
pub async fn run(job: Job, thread: FirstThread) -> laravel::Result<()> {
    let Some(begun) = jobs::begin(&job).await? else {
        return Ok(());
    };
    let mut log = JobLog::open(&job).withhold_from(PAIRING);
    if begun == Begun::Again {
        log.say("The Kitchen was interrupted during this launch. It runs again from the start; what is there is kept.")
            .await?;
    }

    let history = box_changes::history::launch_begins(&job, false).await;
    let launched = match tokio::time::timeout(DEADLINE, launch(&job, &thread, &mut log)).await {
        Ok(launched) => launched,
        Err(_) => {
            log.say("!! the launch ran out of time and was stopped").await?;
            stop("The launch took too long and was stopped. Launching again repairs the Box.")
        }
    };
    match launched {
        Ok(()) => {
            log.end(PhaseOutcome::Done).await?;
            box_changes::history::launch_ended(&job, history, LaunchOutcome::Done).await;
            conclude(&job, End::done()).await
        }
        Err(Failure::Stopped(Stopped { exit, failure })) => {
            log.end(PhaseOutcome::Failed).await?;
            box_changes::history::launch_ended(&job, history, LaunchOutcome::Failed).await;
            conclude(&job, End::failed(exit, failure)).await
        }
        Err(Failure::Error(error)) => {
            log.say(format!("error: {error}")).await?;
            log.end(PhaseOutcome::Failed).await?;
            box_changes::history::launch_ended(&job, history, LaunchOutcome::Failed).await;
            Err(error)
        }
    }
}

async fn launch(job: &Job, thread: &FirstThread, log: &mut JobLog) -> Result<(), Failure> {
    let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(&job.machine)).await? else {
        return stop("The Box's record is gone, so there is nothing to launch.");
    };
    if job.user_id != record.user_id {
        return stop("This Box belongs to a different launcher.");
    }
    let Target::Link(_) = record.target()? else {
        return stop("This Box is not for a link.");
    };
    let Some(launcher) = User::find(record.user_id).await? else {
        return stop("The Box's launcher is gone, so there is nothing to launch.");
    };
    if !matches!(membership::standing(&launcher).await?, Standing::Served) {
        return stop(format!(
            "{} {}",
            LinkRefused::NotAdmitted,
            "Nothing was created or changed."
        ));
    }
    let name = record.name()?;
    let config = laravel::config();
    let settings = config.section::<Launch>();
    let (proxy_url, proxy_key) = match proxy(settings) {
        Ok(configured) => configured,
        Err(refused) => return stop(format!("{refused} Nothing was created or changed.")),
    };
    let tool_bundles = match ToolBundles::configured(settings) {
        Ok(bundles) => bundles,
        Err(failure) => return stop(failure),
    };

    // Exactly these five names reach a Box for a link, whatever a repository's Launch gets.
    let read_secret = format!("kitchen_read_{}", str::random(40));
    let mut secrets = BoxSecrets::default();
    secrets.set("PROXY_API_KEY", proxy_key);
    secrets.set("KITCHEN_READ_SECRET", &read_secret);
    secrets.tell("KITCHEN_READ_URL", laravel::url::to(READ_PATH));
    secrets.tell("GH_GIT_NAME", &launcher.login);
    secrets.tell("GH_GIT_EMAIL", format!("{}@users.noreply.github.com", launcher.login));
    match Redactor::of_box(&record).await {
        Ok(known) => log.redact_known(known),
        Err(error) if redact::undecryptable(&error) => return stop(run::UNREADABLE_VALUE),
        Err(error) => return Err(error.into()),
    }
    log.redact(secrets.values());

    log.begin(1, "machine").await?;
    log.say("A Box for a link holds no GitHub token and mounts no shared volume.")
        .await?;
    let state = machine_state(&name, log).await?;
    if state.is_none() {
        archives::end_lifetime(&record).await?;
    }
    given_secrets::remember(
        name.as_str(),
        record.created_at,
        GivenFrom::Stored,
        &[proxy_key.to_owned(), read_secret.clone()],
    )
    .await?;
    machine(
        &name,
        state,
        &KitchenSetup::default(),
        &[FromImage::box_image()],
        sc::create_without_shared_volumes,
        log,
    )
    .await?;
    check_volumes(&name, log).await?;

    log.begin(2, "files").await?;
    send_files(&name, None, Some(thread), log).await?;
    if let Some(bundles) = &tool_bundles {
        tool_bundle::deliver(bundles, &name, log).await?;
    }

    // Before the Box has it: its first thread may ask before the connection ends. The earlier
    // secret ends here, also when this Launch fails after it.
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        read_secret_hash: Some(read_secret_hash(&read_secret)),
    })
    .await?;
    log.begin(3, "secrets").await?;
    let command = format!(
        "{{ bash ~/.kitchen-setup/box/box.sh secrets && echo '== 4. box' && \
         bash ~/.kitchen-setup/box/box.sh link {proxy_url} {T3_PORT} && \
         echo '== 5. {PAIRING}' && bash ~/.kitchen-setup/box/box.sh pair; }} 2>&1",
    );
    pair(job, record, &name, &command, secrets.stdin(), None, log).await?;

    Ok(())
}

/// Stops the Launch unless Sandcastle says the Machine keeps its shared volumes masked and mounts
/// nothing but the two read-only platform volumes and its own scratch volume. Asked of `sc`, not
/// of the Box, whose root may be a stranger's.
async fn check_volumes(name: &BoxName, log: &mut JobLog) -> Result<(), Failure> {
    let volumes = match sc::shared_volumes(name).await {
        Ok(volumes) => volumes,
        Err(error) => {
            let Some(failed) = error.downcast_ref::<sc::ScFailed>() else {
                return Err(error.into());
            };
            log.say(&failed.output).await?;
            return stop(format!("{}, so nothing was handed to the Box.", failed.what));
        }
    };
    let own = |mount: &sc::Mount| {
        (matches!(mount.source.as_str(), "sc-platform" | "sc-keys") && mount.readonly)
            || (mount.device == "scratch" && mount.own_scratch)
    };
    let shared: Vec<String> = volumes
        .mounts
        .iter()
        .filter(|mount| !own(mount))
        .map(|mount| format!("{} at {}", mount.source, mount.path))
        .collect();
    if !volumes.no_shared_volumes {
        return stop(
            "The Box was not created without the shared volumes, so nothing was handed to it. Delete the Box and \
             launch the link again.",
        );
    }
    if !shared.is_empty() {
        return stop(format!(
            "The Box mounts a volume another Box can reach ({}), so nothing was handed to it. Delete the Box and \
             launch the link again.",
            shared.join(", ")
        ));
    }

    Ok(())
}

/// What `boxes.read_secret_hash` holds of a read secret.
pub fn read_secret_hash(secret: &str) -> String {
    Sha256::digest(secret)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
