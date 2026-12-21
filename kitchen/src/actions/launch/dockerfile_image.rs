//! A fresh Box's image from the repository's Dockerfile (#472, MVP-B). The default branch's
//! pinned commit decides it (`image_at`); a pull request's branch never does. The image is
//! built once per build key in a throwaway builder Box, packaged and imported privately into the
//! Launch Project by `sc`, test-booted in a throwaway verifier Box, and only then named by the
//! cache alias `kitchen-dockerfile-<32 hex of the key>`. A Launch whose key has an alias boots
//! from its fingerprint and builds nothing.
//!
//! The builder Box gets the Kitchen base files and the filtered build files, nothing else: no
//! repository secret, GitHub token or shared credential reaches it.

use std::fmt::Write as _;
use std::io;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use laravel::auth::social::Token;
use laravel::cache::{self, LockTimeout};
use laravel::model::update;
use laravel::prelude::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::build_output;
use super::run::{self, Failure, FromImage, run_logged, stop};
use super::{BoxName, ContextPath, HostAccess, ImageAt, Snapshot, SnapshotRefused, image_at};
use crate::actions::archives::Scratch;
use crate::actions::dockerfile_images;
use crate::actions::github::ResolvedRepository;
use crate::actions::github::image_tree::GitMode;
use crate::actions::job_log::JobLog;
use crate::actions::jobs::Start;
use crate::actions::sc::{self, ScFailed};
use crate::config::image_build::ImageBuild;
use crate::models::{BoxRecord, Job, User};

include!(concat!(env!("OUT_DIR"), "/kitchen_base_files.rs"));

/// The encoding of [`BuildKey`]. Raise it when what the key covers or how it is written changes.
pub const KEY_FORMAT: &str = "kitchen-dockerfile-key/2";
/// The machine-image packaging contract `sc image build package` writes.
pub const CONTRACT_VERSION: u32 = 1;
/// The tag the builder gives the embedded Kitchen base. A recipe starts `FROM` it.
pub const BASE_TAG: &str = "sandcastle/kitchen-base:1";
pub const ALIAS_PREFIX: &str = "kitchen-dockerfile-";
const CANDIDATE_PREFIX: &str = "kitchen-dockerfile-candidate-";
const PREVIOUS_PREFIX: &str = "kitchen-dockerfile-previous-";

/// The lock store the server and the queue worker share.
const LOCK_STORE: &str = "database";
/// How long one build may hold its key's lock. Longer than [`BUILD_DEADLINE`] and the cleanup.
const LOCK_MINUTES: i64 = 40;
/// How long a build job for Launches waits for another build of the same key.
const WAIT_MINUTES: i64 = 35;
/// One build, from the builder's create to the alias. Inside the Launch's own deadline, so the
/// builder and the verifier are deleted on every way out of a build.
const BUILD_DEADLINE: Duration = Duration::from_secs(30 * 60);

/// What a Launch boots, read from the default branch.
pub(super) enum Chosen {
    /// No `[image]` on the default branch: the stock image and the Repository image of #395.
    Legacy,
    /// The default branch has `[image]` and the Box exists: it keeps its disk.
    Existing,
    /// The verified image a new Box is created from. There is no fallback to another image.
    Image(FromImage),
    /// The key's image is not built yet. The build job builds it on the queue `bakes`, and the
    /// Launch waits for it without holding a queue worker (`image_wait`). The build job's ID.
    Wait(u64),
}

/// The SHA-256 of a versioned, length-delimited encoding of everything a build reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildKey(String);

impl BuildKey {
    pub fn hex(&self) -> &str {
        &self.0
    }

    /// The cache alias of the verified image of this key.
    pub fn alias(&self) -> String {
        format!("{ALIAS_PREFIX}{}", &self.0[..32])
    }

    fn candidate(&self) -> String {
        format!("{CANDIDATE_PREFIX}{}", &self.0[..32])
    }

    /// The image the cache alias named before a rebuild moved it, kept for a rollback.
    pub fn previous(&self) -> String {
        format!("{PREVIOUS_PREFIX}{}", &self.0[..32])
    }

    /// The 12 hex digits the builder, the verifier and the build's lock are named by.
    fn short(&self) -> &str {
        &self.0[..12]
    }

    fn builder(&self) -> BoxName {
        format!("kb-{}", self.short())
            .parse()
            .expect("kb- and hex is a Box name")
    }

    fn verifier(&self) -> BoxName {
        format!("kv-{}", self.short())
            .parse()
            .expect("kv- and hex is a Box name")
    }
}

/// What the build key covers. The commit, the branch, the launcher and the tools are not in it.
#[derive(Debug, Clone)]
pub struct KeyInputs<'a> {
    pub repository_id: u64,
    pub base_sha256: &'a str,
    pub recipe_path: &'a str,
    pub recipe_sha256: &'a str,
    /// The context entries after the ignore rules: path, Git mode and blob ID.
    pub entries: Vec<(&'a str, &'a str, &'a str)>,
    pub arch: &'a str,
}

pub fn build_key(inputs: &KeyInputs) -> BuildKey {
    let mut entries = inputs.entries.clone();
    entries.sort();
    entries.dedup();

    let mut hasher = Sha256::new();
    let mut field = |bytes: &[u8]| {
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    };
    field(KEY_FORMAT.as_bytes());
    field(&inputs.repository_id.to_be_bytes());
    field(CONTRACT_VERSION.to_string().as_bytes());
    field(inputs.base_sha256.as_bytes());
    field(inputs.recipe_path.as_bytes());
    field(inputs.recipe_sha256.as_bytes());
    field(entries.len().to_string().as_bytes());
    for (path, mode, blob) in &entries {
        field(path.as_bytes());
        field(mode.as_bytes());
        field(blob.as_bytes());
    }
    field(inputs.arch.as_bytes());

    BuildKey(hex(&hasher.finalize()))
}

/// The SHA-256 of the embedded Kitchen base: each file's path, mode and bytes, length-delimited.
pub fn base_sha256() -> String {
    let mut hasher = Sha256::new();
    for (path, executable, bytes) in KITCHEN_BASE_FILES {
        for part in [path.as_bytes(), if *executable { b"755" } else { b"644" }, bytes] {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part);
        }
    }

    hex(&hasher.finalize())
}

/// The architecture of the Kitchen's Machine, which the Launch Project's Boxes share.
pub fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// A malformed default-branch file that names `[image]` still opts out of Repository images.
/// The Launch reports the error when it reads the pinned commit.
pub(super) fn requested(default_setup: Option<&str>) -> bool {
    default_setup.is_some_and(|text| match super::ImageConfig::parse_default(text) {
        Ok(read) => read.image.is_some(),
        Err(_) => text.lines().any(|line| line.trim_start().starts_with("[image]")),
    })
}

/// The image of a Launch. `default_setup` is the default branch's `kitchen-setup.toml`: without
/// `[image]` in it nothing more is asked, so a repository without `[image]` launches as before.
pub(super) async fn choose(
    job: &Job,
    token: &Token,
    repository: &ResolvedRepository,
    default_setup: Option<&str>,
    existing: Option<&BoxRecord>,
    log: &mut JobLog,
) -> Result<Chosen, Failure> {
    if !requested(default_setup) {
        return Ok(Chosen::Legacy);
    }
    let Some(planned) = plan(token, repository, log).await? else {
        return Ok(Chosen::Legacy);
    };
    let key = &planned.key;
    if let Some(record) = existing {
        drift(record, key, log).await?;
        return Ok(Chosen::Existing);
    }

    if let Some(fingerprint) = leased(key, job).await? {
        log.say(format!("Dockerfile image: hit, {} is {fingerprint}", key.alias()))
            .await?;
        return Ok(Chosen::Image(FromImage::dockerfile(key.alias(), fingerprint)));
    }
    log.say(format!("Dockerfile image: miss, {} is not there", key.alias()))
        .await?;
    let launcher = User::find_or_fail(job.user_id).await?;
    let build = match super::dockerfile_rebuild::start_build(&launcher, token, repository).await? {
        Start::Started(build) => {
            log.say(format!("Dockerfile image: build job {} builds it", build.id))
                .await?;
            build
        }
        Start::Busy(build) => {
            log.say(format!(
                "Dockerfile image: build job {} builds this repository's image already; this Launch waits for it",
                build.id
            ))
            .await?;
            build
        }
    };

    Ok(Chosen::Wait(build.id))
}

/// What a build of the default branch's `[image]` reads, and its key.
pub(super) struct Planned {
    pub snapshot: Box<Snapshot>,
    pub kept: Vec<ContextPath>,
    pub key: BuildKey,
    pub recipe_sha256: String,
}

/// Pins the default branch, applies the ignore rules and computes the build key, with a log line
/// for each. `None` when the default branch has no `[image]`.
pub(super) async fn plan(
    token: &Token,
    repository: &ResolvedRepository,
    log: &mut JobLog,
) -> Result<Option<Planned>, Failure> {
    let snapshot = match image_at(token, repository).await {
        Ok(ImageAt::Legacy(_)) => return Ok(None),
        Ok(ImageAt::Snapshot(snapshot)) => snapshot,
        Err(error) => {
            if let Some(refused) = error.downcast_ref::<SnapshotRefused>() {
                log.say(format!("!! Dockerfile image: {refused}")).await?;
                return stop(format!(
                    "The repository's [image] cannot be built: {refused}. Change it on the default branch. Nothing \
                     was created or changed."
                ));
            }
            return Err(error.into());
        }
    };
    log.say(format!(
        "Dockerfile image: {} from {} at {}",
        snapshot.dockerfile_path.as_str(),
        snapshot.default_ref,
        snapshot.commit.as_str()
    ))
    .await?;

    let kept = surviving(&snapshot, log).await?;
    let recipe_sha256 = hex(&Sha256::digest(&snapshot.recipe_bytes));
    let base = base_sha256();
    let key = build_key(&KeyInputs {
        repository_id: snapshot.repository_id,
        base_sha256: &base,
        recipe_path: snapshot.dockerfile_path.as_str(),
        recipe_sha256: &recipe_sha256,
        entries: snapshot
            .entries
            .iter()
            .filter(|entry| kept.contains(&entry.path))
            .map(|entry| (entry.path.as_str(), entry.mode.as_str(), entry.blob.as_str()))
            .collect(),
        arch: arch(),
    });
    log.say(format!(
        "Dockerfile image: recipe sha256 {recipe_sha256}, build key {}, {}",
        key.hex(),
        arch()
    ))
    .await?;

    Ok(Some(Planned {
        snapshot,
        kept,
        key,
        recipe_sha256,
    }))
}

/// A Box that exists keeps its disk. When its Machine was created from another key's image than
/// the default branch builds now, the log says so, with both fingerprints, and nothing is built
/// or replaced: a new image reaches the Box only when it is deleted and launched again.
async fn drift(record: &BoxRecord, key: &BuildKey, log: &mut JobLog) -> Result<(), Failure> {
    let current = key.alias();
    let line = match (&record.dockerfile_alias, &record.dockerfile_fingerprint) {
        (Some(alias), Some(fingerprint)) if *alias == current => {
            format!("Dockerfile image: the Box exists and runs this key's image, {fingerprint}; it keeps its disk")
        }
        (Some(alias), fingerprint) => {
            let now = match sc::image_aliases().await {
                Ok(aliases) => aliases.into_iter().find(|found| found.name == current).map_or_else(
                    || "not built yet".to_owned(),
                    |found| found.fingerprint.to_ascii_lowercase(),
                ),
                Err(error) => format!("unknown ({error})"),
            };
            format!(
                "!! Dockerfile image drift: the Box was created from {alias} ({}), the default branch now builds \
                 {current} ({now}). The Box keeps its disk; delete it and launch it again to boot the new image",
                fingerprint.as_deref().unwrap_or("fingerprint not recorded")
            )
        }
        (None, _) => format!(
            "Dockerfile image: the Box exists and keeps its disk; the image it was created from is not recorded, \
             the default branch now builds {current}"
        ),
    };
    log.say(line).await?;

    Ok(())
}

/// Notes on the Box's record the Dockerfile image its new Machine was created from, as its alias
/// and fingerprint, or that it was created from another image.
pub(super) async fn note_created(record: &BoxRecord, created_from: Option<&(String, String)>) -> laravel::Result<()> {
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        dockerfile_alias: created_from.map(|(alias, _)| alias.as_str()),
        dockerfile_fingerprint: created_from.map(|(_, fingerprint)| fingerprint.as_str()),
    })
    .await?;

    Ok(())
}

/// The context names Docker's ignore rules leave, by `sc image build filter`. Rules only narrow
/// the snapshot's selection. The recipe is sent apart, so it is never a context name here unless
/// the rules keep it.
async fn surviving(snapshot: &Snapshot, log: &mut JobLog) -> Result<Vec<ContextPath>, Failure> {
    let names: Vec<ContextPath> = snapshot.entries.iter().map(|entry| entry.path.clone()).collect();
    let Some(rules) = &snapshot.ignore_rules else {
        return Ok(names);
    };
    let input = serde_json::to_vec(&serde_json::json!({
        "recipe": snapshot.entries[0].path.as_str(),
        "paths": names.iter().map(ContextPath::as_str).collect::<Vec<_>>(),
        "ignore_rules": String::from_utf8_lossy(&rules.bytes),
    }))?;
    let result = sc::image_build_filter(input).run().await?;
    #[derive(Deserialize)]
    struct Filtered {
        kept: Vec<String>,
        ignored: Vec<String>,
    }
    let filtered: Filtered = match (result.successful(), serde_json::from_str(&result.output())) {
        (true, Ok(filtered)) => filtered,
        _ => {
            log.say(format!("!! sc image build filter: {}", result.error_output().trim()))
                .await?;
            return stop(format!(
                "The ignore rules of {} cannot be applied. Nothing was created or changed.",
                rules.path.as_str()
            ));
        }
    };
    if !filtered.ignored.is_empty() {
        log.say(format!(
            "Dockerfile image: {} leaves out {}",
            rules.path.as_str(),
            filtered.ignored.join(", ")
        ))
        .await?;
    }

    Ok(names
        .into_iter()
        .filter(|name| filtered.kept.iter().any(|kept| kept == name.as_str()))
        .collect())
}

/// The fingerprint the key's alias names, when it names one.
async fn cached(key: &BuildKey) -> Result<Option<String>, Failure> {
    let alias = key.alias();
    let aliases = match sc::image_aliases().await {
        Ok(aliases) => aliases,
        Err(error) => {
            let Some(failed) = error.downcast_ref::<ScFailed>() else {
                return Err(error.into());
            };
            return stop(format!(
                "{}, so the Kitchen cannot tell whether the Dockerfile image is built. Nothing was created.",
                failed.what
            ));
        }
    };

    Ok(aliases
        .into_iter()
        .find(|found| found.name == alias)
        .map(|found| found.fingerprint.to_ascii_lowercase()))
}

/// The fingerprint the key's alias names, leased for the Launch so no collection deletes it
/// before the Box's record names it.
async fn leased(key: &BuildKey, job: &Job) -> Result<Option<String>, Failure> {
    match dockerfile_images::lease(&key.alias(), job.id).await {
        Ok(fingerprint) => Ok(fingerprint),
        Err(error) => match error.downcast_ref::<ScFailed>() {
            Some(failed) => stop(format!(
                "{}, so the Kitchen cannot tell whether the Dockerfile image is built. Nothing was created.",
                failed.what
            )),
            None => Err(error.into()),
        },
    }
}

/// The lock of the builds whose builder and verifier are named by `short`. Two keys that share
/// their first 12 hex digits would share those Boxes too, so they share the lock.
fn lock_name(short: &str) -> String {
    format!("kitchen-dockerfile:{short}")
}

/// What a build job does with the key's image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Build {
    /// A Launch missed it: build it unless another build set the alias meanwhile.
    Missing,
    /// A Kitchen admin asked for it again (`sc kitchen image rebuild`): build it even when the
    /// alias names an image.
    Again,
}

/// A build job's build of the key's image, under the key's lock. A rebuild does not wait for the
/// lock: another build of the key runs, and its image is as fresh. A build for Launches waits for
/// it, then finds the alias the other build set. A failure leaves the cache alias where it was.
pub(super) async fn build_for_job(
    job: &Job,
    token: &Token,
    planned: &Planned,
    what: Build,
    log: &mut JobLog,
) -> Result<String, Failure> {
    let key = &planned.key;
    match (what, cached(key).await?) {
        (Build::Missing, Some(fingerprint)) => {
            log.say(format!("Dockerfile image: hit, built by another build, {fingerprint}"))
                .await?;
            return Ok(fingerprint);
        }
        (Build::Missing, None) => {
            log.say(format!(
                "Dockerfile image: miss, {} is not there; building it",
                key.alias()
            ))
            .await?
        }
        (Build::Again, Some(fingerprint)) => {
            log.say(format!(
                "Dockerfile image: {} is {fingerprint}; building it again",
                key.alias()
            ))
            .await?
        }
        (Build::Again, None) => {
            log.say(format!("Dockerfile image: {} is not there; building it", key.alias()))
                .await?
        }
    }
    let builds_in = BuildsIn::of(job, what);
    let lock = held_by(job, key).await?;
    let built = match what {
        Build::Again => {
            lock.get(|| async { Ok(build(token, planned, &builds_in, &mut *log).await) })
                .await?
        }
        Build::Missing => {
            let waited = lock
                .block(WAIT_MINUTES.minutes())
                .get(|| async { Ok(build_unless_cached(token, planned, &builds_in, &mut *log).await) })
                .await;
            match waited {
                Ok(built) => Some(built),
                Err(error) if error.is::<LockTimeout>() => None,
                Err(error) => return Err(error.into()),
            }
        }
    };
    let Some(built) = built else {
        return stop(match what {
            Build::Again => {
                "Another build of this key runs now. Rebuild again when it has ended. Nothing was built.".to_owned()
            }
            Build::Missing => {
                format!("Another build of this key held it for more than {WAIT_MINUTES} minutes. Nothing was built.")
            }
        });
    };

    match what {
        Build::Again => {
            built.map_err(|failure| failure.then(" The cache alias still names the image it named before."))
        }
        Build::Missing => built,
    }
}

/// Under the key's lock: another build may have set the alias while this one waited.
async fn build_unless_cached(
    token: &Token,
    planned: &Planned,
    builds_in: &BuildsIn,
    log: &mut JobLog,
) -> Result<String, Failure> {
    let key = &planned.key;
    if let Some(fingerprint) = cached(key).await? {
        log.say(format!("Dockerfile image: hit, built by another build, {fingerprint}"))
            .await?;
        return Ok(fingerprint);
    }

    build(token, planned, builds_in, log).await
}

/// The cache entry that names the lock a build job's attempt holds and its owner, so the next
/// attempt can release what a killed one left held.
fn holder_entry(job: &Job) -> String {
    format!("kitchen-dockerfile-holder:{}", job.id)
}

#[derive(serde::Serialize, Deserialize)]
struct Holder {
    lock: String,
    owner: String,
}

/// The key's lock for this build job's attempt. Its owner is noted first, so when the worker is
/// killed holding it (a Kitchen restart), the job's next attempt releases it (see
/// [`release_left_by`]) and does not wait the lock's 40 minutes out.
async fn held_by(job: &Job, key: &BuildKey) -> laravel::Result<cache::Lock> {
    let store = cache::store(LOCK_STORE)?;
    let lock = store.lock(&lock_name(key.short()), LOCK_MINUTES.minutes());
    store
        .put(
            &holder_entry(job),
            Holder {
                lock: lock.name().to_owned(),
                owner: lock.owner().to_owned(),
            },
            (LOCK_MINUTES + 5).minutes(),
        )
        .await?;

    Ok(lock)
}

/// Releases the key's lock an earlier attempt of this build job took and could not release:
/// its worker was killed. Only that owner's lock is released; another build's stays held.
pub(super) async fn release_left_by(job: &Job, log: &mut JobLog) -> laravel::Result<()> {
    let store = cache::store(LOCK_STORE)?;
    let Some(holder) = store.get::<Holder>(&holder_entry(job)).await? else {
        return Ok(());
    };
    if store.restore_lock(&holder.lock, &holder.owner).release().await? {
        log.say(format!(
            "Dockerfile image: released {}, which the interrupted attempt held",
            holder.lock
        ))
        .await?;
    }
    store.forget(&holder_entry(job)).await?;

    Ok(())
}

/// The phases of a build, by name, for the log and the failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Builder,
    Context,
    Build,
    Package,
    Import,
    Verify,
    Alias,
}

impl Phase {
    /// A phase of the image build service's `result.json`, which names only those before the
    /// import.
    fn remote(word: &str) -> Option<Self> {
        [Self::Builder, Self::Context, Self::Build, Self::Package]
            .into_iter()
            .find(|phase| phase.word() == word)
    }

    fn word(self) -> &'static str {
        match self {
            Self::Builder => "builder",
            Self::Context => "context",
            Self::Build => "build",
            Self::Package => "package",
            Self::Import => "import",
            Self::Verify => "verify",
            Self::Alias => "alias",
        }
    }
}

/// A build that stops says where and why. Its caller adds what that means for it.
fn failed<T>(phase: Phase, why: impl AsRef<str>) -> Result<T, Failure> {
    stop(format!(
        "The Dockerfile image could not be built in its {} phase: {}",
        phase.word(),
        why.as_ref()
    ))
}

/// Where a build makes the image: a throwaway builder Box in the Launch Project, or the image
/// build service when the Kitchen is enrolled with one (`KITCHEN_IMAGE_BUILD_SERVICE`).
enum BuildsIn {
    BuilderBox,
    Service(Service),
}

struct Service {
    dir: String,
    /// `kitchen-<build job id>-<attempt start>`: a retried attempt is a new request, and the
    /// same attempt can ask about its build again.
    request_id: String,
    refresh: bool,
}

impl BuildsIn {
    /// `job` must be as the attempt's `jobs::begin` left it: the request id counts its start.
    fn of(job: &Job, what: Build) -> Self {
        let config = laravel::config();
        let Some(dir) = config.section::<ImageBuild>().service() else {
            return Self::BuilderBox;
        };

        Self::Service(Service {
            dir: dir.to_owned(),
            request_id: format!(
                "kitchen-{}-{}",
                job.id,
                job.attempt_started_at.map_or(0, |at| at.as_second())
            ),
            refresh: what == Build::Again,
        })
    }
}

/// Builds, imports and verifies the image, then points the key's alias at it. The builder and
/// the verifier are deleted whatever happens.
async fn build(token: &Token, planned: &Planned, builds_in: &BuildsIn, log: &mut JobLog) -> Result<String, Failure> {
    let key = &planned.key;
    let builder = key.builder();
    let verifier = key.verifier();
    sweep(key, log).await?;
    remove_box(&builder, log).await?;
    remove_box(&verifier, log).await?;
    let built = match tokio::time::timeout(
        BUILD_DEADLINE,
        phases(token, planned, builds_in, &builder, &verifier, log),
    )
    .await
    {
        Ok(built) => built,
        Err(_) => stop(format!(
            "The Dockerfile image was not built within {} minutes. No Box was created.",
            BUILD_DEADLINE.as_secs() / 60
        )),
    };
    for name in [&builder, &verifier] {
        if let Err(error) = remove_box(name, log).await {
            let error = match error {
                Failure::Stopped(stopped) => stopped.failure,
                Failure::Error(error) => error.to_string(),
            };
            log.say(format!("!! {name} was not deleted: {error}")).await?;
        }
    }

    built
}

async fn phases(
    token: &Token,
    planned: &Planned,
    builds_in: &BuildsIn,
    builder: &BoxName,
    verifier: &BoxName,
    log: &mut JobLog,
) -> Result<String, Failure> {
    let started = Instant::now();
    let mut timed = Timed { last: started };
    let (packaged, claimed) = match builds_in {
        BuildsIn::BuilderBox => (on_builder(token, planned, builder, &mut timed, log).await?, None),
        BuildsIn::Service(service) => {
            let (packaged, fingerprint) = on_service(token, planned, service, log).await?;
            timed.last = Instant::now();
            (packaged, Some(fingerprint))
        }
    };

    publish(planned, packaged, claimed.as_deref(), verifier, started, timed, log).await
}

/// The split image a build packaged, in `image/` of its scratch directory.
struct Packaged(Scratch);

impl Packaged {
    fn new() -> io::Result<Self> {
        Ok(Self(Scratch::new("dockerfile-image")?))
    }

    fn out(&self) -> String {
        self.0.dir().join("image").to_string_lossy().into_owned()
    }
}

/// The builder Box's part: create it, send it the build files, build, then export and package.
async fn on_builder(
    token: &Token,
    planned: &Planned,
    builder: &BoxName,
    timed: &mut Timed,
    log: &mut JobLog,
) -> Result<Packaged, Failure> {
    let snapshot = &planned.snapshot;
    let box_image = FromImage::box_image();
    log.say(format!(
        "Dockerfile image: builder {builder} from {}, with nesting",
        box_image.alias()
    ))
    .await?;
    let nesting = HostAccess {
        nesting: true,
        kvm: false,
        vsock: false,
    };
    if run_logged(sc::create(builder, box_image.alias(), nesting)?, log).await? != Some(0) {
        return failed(Phase::Builder, format!("{builder} could not be created."));
    }
    run::answer(builder).await?;
    timed.mark(Phase::Builder, log).await?;

    let archive = context_archive(snapshot, &snapshot.bodies(token, &planned.kept).await?)?;
    let sent = run_logged(
        sc::connect(
            builder,
            &format!("rm -rf {WORK} && mkdir -p {WORK} && tar -x -C {WORK}"),
        )?
        .input(archive)
        .timeout(5.minutes()),
        log,
    )
    .await?;
    if sent != Some(0) {
        return failed(Phase::Context, "the build files could not be sent to the builder.");
    }
    timed.mark(Phase::Context, log).await?;

    let built = build_output::run(
        sc::connect(builder, &build_script(snapshot.entries[0].path.as_str()))?.timeout(25.minutes()),
        log,
    )
    .await?;
    match built {
        Some(0) => {}
        Some(code) => return failed(Phase::Build, build_failure(code)),
        None => return failed(Phase::Build, "docker build did not finish in time."),
    }
    timed.mark(Phase::Build, log).await?;

    let packaged = Packaged::new()?;
    let out = packaged.out();
    let result = sc::export_and_package(builder, EXPORT, &out, arch())?.run().await?;
    #[derive(Deserialize)]
    struct Package {
        sha256: String,
        contract_version: u32,
    }
    let package: Package = match (result.successful(), serde_json::from_str(&result.output())) {
        (true, Ok(package)) => package,
        _ => {
            log.say(result.error_output().trim()).await?;
            return failed(Phase::Package, "docker export or sc image build package failed.");
        }
    };
    check_contract(package.contract_version)?;
    log.say(format!("Dockerfile image: packaged, rootfs sha256 {}", package.sha256))
        .await?;
    timed.mark(Phase::Package, log).await?;

    Ok(packaged)
}

fn check_contract(version: u32) -> Result<(), Failure> {
    if version != CONTRACT_VERSION {
        return failed(
            Phase::Package,
            format!("sc packaged contract {version} where the Kitchen expects {CONTRACT_VERSION}."),
        );
    }

    Ok(())
}

/// What `sc image build remote` writes to `result.json`.
#[derive(Deserialize)]
struct RemoteResult {
    ok: bool,
    #[serde(default)]
    job_id: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    fingerprint: String,
    #[serde(default)]
    contract_version: u32,
    #[serde(default)]
    phases: Vec<RemotePhase>,
    #[serde(default)]
    phase: String,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct RemotePhase {
    phase: String,
    seconds: u64,
}

/// The image build service's part: one `sc image build remote` takes the build files and leaves
/// the packaged image. No builder Box is created.
async fn on_service(
    token: &Token,
    planned: &Planned,
    service: &Service,
    log: &mut JobLog,
) -> Result<(Packaged, String), Failure> {
    let snapshot = &planned.snapshot;
    log.say("Dockerfile image: the build service builds it in an isolated worker")
        .await?;
    let archive = context_archive(snapshot, &snapshot.bodies(token, &planned.kept).await?)?;
    let packaged = Packaged::new()?;
    let out = packaged.out();
    let remote = sc::image_build_remote(&sc::RemoteBuild {
        service: &service.dir,
        key: planned.key.hex(),
        // The tar holds the recipe under `recipe/` at its context path, as the builder Box's.
        recipe: snapshot.entries[0].path.as_str(),
        commit: snapshot.commit.as_str(),
        repository_id: snapshot.repository_id,
        request_id: &service.request_id,
        arch: arch(),
        out: &out,
        refresh: service.refresh,
    })
    .input(archive)
    .timeout(25.minutes());
    let Some(exit) = build_output::run(remote, log).await? else {
        if run_logged(
            sc::image_build_cancel(&service.dir, snapshot.repository_id, &service.request_id),
            log,
        )
        .await?
            != Some(0)
        {
            log.say(format!(
                "!! the build service was not told to stop {}",
                service.request_id
            ))
            .await?;
        }
        return failed(Phase::Build, "docker build did not finish in time.");
    };
    let result: RemoteResult = match std::fs::read(packaged.0.dir().join("image/result.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    {
        Some(result) => result,
        None => {
            return failed(
                Phase::Build,
                format!("sc image build remote ended with exit {exit} and wrote no result the Kitchen reads."),
            );
        }
    };
    if !result.ok {
        let phase = Phase::remote(&result.phase).unwrap_or(Phase::Build);
        return failed(phase, result.message);
    }
    log.say(format!("Dockerfile image: build service job {}", result.job_id))
        .await?;
    check_contract(result.contract_version)?;
    for done in &result.phases {
        let Some(phase) = Phase::remote(&done.phase) else {
            continue;
        };
        if phase == Phase::Package {
            log.say(format!("Dockerfile image: packaged, rootfs sha256 {}", result.sha256))
                .await?;
        }
        log.say(format!("Dockerfile image: {} done, {}s", phase.word(), done.seconds))
            .await?;
    }

    Ok((packaged, result.fingerprint.to_ascii_lowercase()))
}

/// Imports the packaged image, verifies it and points the key's alias at it: the same for every
/// place a build runs. `claimed` is the fingerprint the image build service says it packaged.
async fn publish(
    planned: &Planned,
    packaged: Packaged,
    claimed: Option<&str>,
    verifier: &BoxName,
    started: Instant,
    mut timed: Timed,
    log: &mut JobLog,
) -> Result<String, Failure> {
    let key = &planned.key;
    let snapshot = &planned.snapshot;
    let description = format!(
        "kitchen-dockerfile key={} recipe={} repository={} commit={}",
        key.hex(),
        planned.recipe_sha256,
        snapshot.repository_id,
        snapshot.commit.as_str()
    );
    // What the cache alias names now: nothing on a Launch's miss, the last good image on a rebuild.
    let before = cached(key).await?;
    let imported = sc::image_import(&packaged.out(), &key.candidate(), &description)?
        .run()
        .await?;
    #[derive(Deserialize)]
    struct Imported {
        fingerprint: String,
        reused: bool,
    }
    let imported: Imported = match (imported.successful(), serde_json::from_str(&imported.output())) {
        (true, Ok(imported)) => imported,
        _ => {
            log.say(imported.error_output().trim()).await?;
            return failed(Phase::Import, "sc image import failed.");
        }
    };
    drop(packaged);
    let fingerprint = imported.fingerprint.to_ascii_lowercase();
    log.say(format!(
        "Dockerfile image: imported {fingerprint}{}",
        if imported.reused {
            ", the same image as before"
        } else {
            ""
        }
    ))
    .await?;
    if let Some(claimed) = claimed.filter(|claimed| !claimed.eq_ignore_ascii_case(&fingerprint)) {
        if run_logged(sc::remove_image(&key.candidate())?, log).await? != Some(0) {
            log.say(format!("!! the imported image {} stays", key.candidate()))
                .await?;
        }
        return failed(
            Phase::Import,
            format!("the build service packaged {claimed}, but the image imported as {fingerprint}."),
        );
    }
    timed.mark(Phase::Import, log).await?;

    if before.as_deref() == Some(fingerprint.as_str()) {
        log.say(format!(
            "Dockerfile image: the build made the image {} names already; nothing moves",
            key.alias()
        ))
        .await?;
        if run_logged(sc::remove_alias(&key.candidate())?, log).await? != Some(0) {
            log.say(format!("!! the candidate alias {} stays", key.candidate()))
                .await?;
        }
        return Ok(fingerprint);
    }
    if let Err(failure) = verify(verifier, &fingerprint, log).await {
        if run_logged(sc::remove_image(&key.candidate())?, log).await? != Some(0) {
            log.say(format!("!! the unverified image {} stays", key.candidate()))
                .await?;
        }
        return Err(failure);
    }
    timed.mark(Phase::Verify, log).await?;

    if run_logged(sc::move_alias(&key.alias(), &fingerprint, &description)?, log).await? != Some(0) {
        return failed(Phase::Alias, format!("{} could not be set.", key.alias()));
    }
    // The image keeps its cache alias alone. A Kitchen whose `sc` lacks `alias rm` leaves the
    // candidate beside it, as before.
    if run_logged(sc::remove_alias(&key.candidate())?, log).await? != Some(0) {
        log.say(format!(
            "!! the candidate alias {} stays beside {}",
            key.candidate(),
            key.alias()
        ))
        .await?;
    }
    if let Some(old) = before {
        keep_previous(key, &old, &fingerprint, log).await?;
    }
    timed.mark(Phase::Alias, log).await?;
    log.say(format!(
        "Dockerfile image: built and verified in {}s, {} is {fingerprint}",
        started.elapsed().as_secs(),
        key.alias()
    ))
    .await?;

    Ok(fingerprint)
}

/// After a rebuild moved the cache alias: the image it named before keeps the alias
/// `kitchen-dockerfile-previous-<32 hex>`, and the one that alias named before that goes, so a
/// key holds at most two images. A failure here is a log line; the new image is in place.
async fn keep_previous(key: &BuildKey, old: &str, new: &str, log: &mut JobLog) -> Result<(), Failure> {
    let previous = key.previous();
    let older = match sc::image_aliases().await {
        Ok(aliases) => aliases
            .into_iter()
            .find(|found| found.name == previous)
            .map(|found| found.fingerprint.to_ascii_lowercase()),
        Err(error) => {
            log.say(format!("!! {previous} was not moved: {error}")).await?;
            return Ok(());
        }
    };
    if let Some(older) = older.filter(|older| older != old && older != new)
        && run_logged(sc::remove_image(&previous)?, log).await? != Some(0)
    {
        log.say(format!("!! the image {older} two builds back stays")).await?;
    }
    if run_logged(sc::move_alias(&previous, old, "kitchen-dockerfile previous")?, log).await? == Some(0) {
        log.say(format!("Dockerfile image: the image before, {old}, is {previous}"))
            .await?;
    } else {
        log.say(format!("!! the image before, {old}, keeps no alias")).await?;
    }

    Ok(())
}

/// Boots a throwaway Box from the candidate and checks what every Box needs before any Launch
/// takes it.
async fn verify(verifier: &BoxName, fingerprint: &str, log: &mut JobLog) -> Result<(), Failure> {
    log.say(format!("Dockerfile image: verifier {verifier} from {fingerprint}"))
        .await?;
    if run_logged(sc::create(verifier, fingerprint, HostAccess::default())?, log).await? != Some(0) {
        return failed(
            Phase::Verify,
            format!("no Box boots from the image: {verifier} could not be created."),
        );
    }
    if run::answer(verifier).await.is_err() {
        return failed(Phase::Verify, format!("{verifier} does not answer `sc connect`."));
    }
    let probed = run_logged(sc::connect(verifier, VERIFY)?.timeout(10.minutes()), log).await?;
    if probed != Some(0) {
        return failed(
            Phase::Verify,
            "a Box from the image lacks systemd, a finished cloud-init, its login user or sudo; the log names which.",
        );
    }

    Ok(())
}

/// How long the sweep holds another build's lock while it deletes that build's Boxes.
const SWEEP_MINUTES: i64 = 12;

/// Deletes the builders and verifiers of other keys that a worker killed mid-build left: those
/// older than [`BUILD_DEADLINE`] whose key's lock this build can take. Holding the lock, no build
/// of that key can start while they go. A Box without a creation time is left alone. Nothing
/// here stops the build: a failure is a log line.
async fn sweep(own: &BuildKey, log: &mut JobLog) -> Result<(), Failure> {
    let machines = match sc::machines().await {
        Ok(machines) => machines,
        Err(error) => {
            log.say(format!("!! leftover builders were not looked for: {error}"))
                .await?;
            return Ok(());
        }
    };
    let now = laravel::time::Timestamp::from(laravel::now());
    let deadline =
        laravel::time::SignedDuration::try_from(BUILD_DEADLINE).unwrap_or(laravel::time::SignedDuration::MAX);
    let mut stale: Vec<(String, Vec<BoxName>)> = Vec::new();
    for machine in machines {
        let Some(short) = throwaway_short(&machine.name) else {
            continue;
        };
        if short == own.short() || !machine.created_at.is_some_and(|at| now.duration_since(at) > deadline) {
            continue;
        }
        let Ok(name) = machine.name.parse::<BoxName>() else {
            continue;
        };
        match stale.iter_mut().find(|(found, _)| found == short) {
            Some((_, names)) => names.push(name),
            None => stale.push((short.to_owned(), vec![name])),
        }
    }

    for (short, names) in stale {
        let lock = cache::store(LOCK_STORE)?.lock(&lock_name(&short), SWEEP_MINUTES.minutes());
        let swept = lock
            .get(|| async {
                for name in &names {
                    log.say(format!(
                        "Dockerfile image: deleting {name}, left by a build that did not finish"
                    ))
                    .await?;
                    if let Err(failure) = remove_box(name, &mut *log).await {
                        let why = match failure {
                            Failure::Stopped(stopped) => stopped.failure,
                            Failure::Error(error) => error.to_string(),
                        };
                        log.say(format!("!! {name} was not deleted: {why}")).await?;
                    }
                }
                Ok(())
            })
            .await?;
        if swept.is_none() {
            let names: Vec<&str> = names.iter().map(BoxName::as_str).collect();
            log.say(format!(
                "Dockerfile image: {} kept, a build of their key runs",
                names.join(", ")
            ))
            .await?;
        }
    }

    Ok(())
}

/// The 12 hex digits of a builder's or verifier's name.
fn throwaway_short(name: &str) -> Option<&str> {
    let short = name.strip_prefix("kb-").or_else(|| name.strip_prefix("kv-"))?;
    (short.len() == 12 && short.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))).then_some(short)
}

async fn remove_box(name: &BoxName, log: &mut JobLog) -> Result<(), Failure> {
    let listed = sc::machines()
        .await?
        .iter()
        .any(|machine| machine.name == name.as_str());
    if listed && run_logged(sc::delete(name)?, log).await? != Some(0) {
        return stop(format!("{name} could not be deleted."));
    }

    Ok(())
}

struct Timed {
    last: Instant,
}

impl Timed {
    async fn mark(&mut self, phase: Phase, log: &mut JobLog) -> laravel::Result<()> {
        let now = Instant::now();
        let since = now.duration_since(self.last).as_secs();
        self.last = now;
        log.say(format!("Dockerfile image: {} done, {since}s", phase.word()))
            .await
    }
}

/// Where the builder keeps the build's files, in its login user's home.
const WORK: &str = "~/.kitchen-dockerfile";

/// What the builder sends to `sc image build package`: the final image's root filesystem, from a
/// container that is created and never started.
const EXPORT: &str = "id=$(sudo docker create kitchen-dockerfile:candidate /never-run) && sudo docker export \"$id\"";

/// The builder's work. Each refusal has its own exit code, which [`build_failure`] names.
fn build_script(recipe: &str) -> String {
    let recipe = single_quoted(recipe);
    format!(
        r#"set -u
cd {WORK} || exit 10
echo '-- docker: the daemon'
sudo systemctl enable --now docker.service >/dev/null 2>&1
for _ in $(seq 1 60); do sudo docker info >/dev/null 2>&1 && break; sleep 1; done
sudo docker info >/dev/null 2>&1 || {{ echo '!! the builder has no running Docker daemon'; exit 11; }}
echo '-- base: docker build -t {BASE_TAG}'
sudo docker build -t {BASE_TAG} base 2>&1 || exit 12
echo '-- recipe: docker build'
sudo docker build -t kitchen-dockerfile:candidate -f recipe/{recipe} context 2>&1 || exit 13
base=$(sudo docker image inspect -f '{{{{json .RootFS.Layers}}}}' {BASE_TAG})
final=$(sudo docker image inspect -f '{{{{json .RootFS.Layers}}}}' kitchen-dockerfile:candidate)
jq -en --argjson b "$base" --argjson f "$final" '$f[:($b|length)] == $b' >/dev/null || {{
  echo '!! the final image does not derive from {BASE_TAG}: its last stage must start FROM {BASE_TAG}'; exit 14; }}
volumes=$(sudo docker image inspect -f '{{{{json .Config.Volumes}}}}' kitchen-dockerfile:candidate)
case "$volumes" in null|'{{}}') ;; *)
  echo "!! the image declares VOLUME $volumes: a Box's storage is its own root and the Launch Project's mounts, and Docker volumes are not provisioned. Remove VOLUME from the Dockerfile and its base stages"; exit 15 ;;
esac
echo '-- built'
"#
    )
}

fn build_failure(code: i32) -> String {
    match code {
        10 => "the build files are not on the builder.".to_owned(),
        11 => "the builder has no running Docker daemon.".to_owned(),
        12 => format!("docker build of {BASE_TAG} failed; the log has the end of Docker's output."),
        13 => "docker build of the repository's Dockerfile failed; the log has the end of Docker's output.".to_owned(),
        14 => format!("the final image does not derive from {BASE_TAG}. Its last stage must start FROM {BASE_TAG}."),
        15 => "the Dockerfile declares VOLUME, which a Box does not provision. Remove it.".to_owned(),
        code => format!("the builder's script ended with exit {code}."),
    }
}

/// A Box from the image: systemd is PID 1, cloud-init has finished, the login user is there and
/// has sudo.
const VERIFY: &str = r#"set -u
pid1=$(ps -p 1 -o comm=)
[ "$pid1" = systemd ] || { echo "!! PID 1 is $pid1, not systemd"; exit 1; }
status=$(cloud-init status --wait 2>/dev/null | sed -n 's/^status: //p')
[ "$status" = done ] || { echo "!! cloud-init: ${status:-no status}"; exit 1; }
[ "$(id -u)" != 0 ] && getent passwd "$(id -un)" >/dev/null && [ -d "$HOME" ] || { echo '!! no login user'; exit 1; }
sudo -n true || { echo '!! the login user has no sudo'; exit 1; }
echo "verified: systemd, cloud-init done, $(id -un) with sudo""#;

/// The tar the builder gets: `base/` (the Kitchen base), `recipe/<Dockerfile>` and `context/`
/// (the files the rules kept), with their relative paths and modes. Nothing else.
pub fn context_archive(snapshot: &Snapshot, files: &[super::ContextFile]) -> io::Result<Vec<u8>> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let mut tar = tar::Builder::new(Vec::new());
    for (path, executable, bytes) in KITCHEN_BASE_FILES {
        append(&mut tar, &format!("base/{path}"), mode(*executable), now, bytes)?;
    }
    let recipe = &snapshot.entries[0];
    append(
        &mut tar,
        &format!("recipe/{}", recipe.path.as_str()),
        mode(recipe.mode == GitMode::Executable),
        now,
        &snapshot.recipe_bytes,
    )?;
    for file in files {
        append(
            &mut tar,
            &format!("context/{}", file.entry.path.as_str()),
            mode(file.entry.mode == GitMode::Executable),
            now,
            &file.bytes,
        )?;
    }
    // An empty context is still a directory.
    let mut header = tar::Header::new_ustar();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_size(0);
    header.set_mode(0o755);
    header.set_mtime(now);
    header.set_cksum();
    tar.append_data(&mut header, "context/", io::empty())?;

    tar.into_inner()
}

fn mode(executable: bool) -> u32 {
    if executable { 0o755 } else { 0o644 }
}

fn append(tar: &mut tar::Builder<Vec<u8>>, path: &str, mode: u32, mtime: u64, bytes: &[u8]) -> io::Result<()> {
    let mut header = tar::Header::new_ustar();
    header.set_size(bytes.len() as u64);
    header.set_mode(mode);
    header.set_mtime(mtime);
    header.set_cksum();

    tar.append_data(&mut header, path, bytes)
}

fn single_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs<'a>(entries: Vec<(&'a str, &'a str, &'a str)>) -> KeyInputs<'a> {
        KeyInputs {
            repository_id: 17,
            base_sha256: "b",
            recipe_path: ".kitchen/Dockerfile",
            recipe_sha256: "r",
            entries,
            arch: "amd64",
        }
    }

    #[test]
    fn the_key_ignores_the_order_of_the_entries_and_changes_with_each_input() {
        let a = ("a.txt", "100644", "1111");
        let b = ("b.txt", "100755", "2222");
        let key = build_key(&inputs(vec![a, b]));
        assert_eq!(key, build_key(&inputs(vec![b, a])));
        assert_eq!(key.hex().len(), 64);

        let mut changed = vec![
            build_key(&KeyInputs {
                repository_id: 18,
                ..inputs(vec![a, b])
            }),
            build_key(&inputs(vec![a])),
            build_key(&inputs(vec![a, ("b.txt", "100644", "2222")])),
            build_key(&inputs(vec![a, ("b.txt", "100755", "3333")])),
            build_key(&inputs(vec![a, ("c.txt", "100755", "2222")])),
        ];
        for (field, value) in [
            ("base", "B"),
            ("recipe_path", "Dockerfile"),
            ("recipe", "R"),
            ("arch", "arm64"),
        ] {
            let mut other = inputs(vec![a, b]);
            match field {
                "base" => other.base_sha256 = value,
                "recipe_path" => other.recipe_path = value,
                "recipe" => other.recipe_sha256 = value,
                _ => other.arch = value,
            }
            changed.push(build_key(&other));
        }
        for other in &changed {
            assert_ne!(&key, other);
        }
    }

    #[test]
    fn length_delimiting_keeps_two_splits_of_one_text_apart() {
        let one = build_key(&inputs(vec![("ab", "100644", "c")]));
        let two = build_key(&inputs(vec![("a", "100644", "bc")]));
        assert_ne!(one, two);
    }

    #[test]
    fn names_follow_the_key() {
        let key = BuildKey("0123456789abcdef".repeat(4));
        assert_eq!(key.alias(), "kitchen-dockerfile-0123456789abcdef0123456789abcdef");
        assert_eq!(key.builder().as_str(), "kb-0123456789ab");
        assert_eq!(key.verifier().as_str(), "kv-0123456789ab");
    }

    #[test]
    fn only_a_builders_or_verifiers_name_has_a_short_key() {
        assert_eq!(throwaway_short("kb-0123456789ab"), Some("0123456789ab"));
        assert_eq!(throwaway_short("kv-0123456789ab"), Some("0123456789ab"));
        for name in [
            "kb-0123456789a",
            "kb-0123456789abc",
            "kb-0123456789AB",
            "kx-0123456789ab",
            "bob-kitchen-7",
        ] {
            assert_eq!(throwaway_short(name), None, "{name}");
        }
    }

    #[test]
    fn the_base_is_embedded_and_hashed() {
        assert!(KITCHEN_BASE_FILES.iter().any(|(path, _, _)| *path == "Dockerfile"));
        assert_eq!(base_sha256(), base_sha256());
        assert_eq!(base_sha256().len(), 64);
    }
}
