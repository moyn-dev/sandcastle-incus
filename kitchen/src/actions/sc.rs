//! Running `sc`, the only way the Kitchen reaches Sandcastle. Every command goes through the
//! framework's process API, so `process::fake()` answers it in tests. Each function builds one
//! `sc` command for a Box in the Launch Project; the caller sets a timeout and runs it.
//!
//! Never turn the result of a command that talks to a Box into `ProcessFailed`
//! (`ensure_successful`): that error carries the command's output, and the worker reports it to
//! the log file. A pairing link or a secret a tool echoed would go with it.

use std::env;

use laravel::cache;
use laravel::prelude::*;
use laravel::process::Process;
use laravel::task;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::boxes::T3_PORT;
use crate::actions::launch::{BoxName, HostAccess};
use crate::config::launch::Launch;

/// A Machine of the Launch Project, as `sc ls --json` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub name: String,
    pub state: MachineState,
    /// Absent while the Machine has no address.
    pub private_ip: Option<String>,
    /// Its Machine Public Hostnames, none when the Launch Project has no Project Domain.
    pub public_hostnames: Vec<String>,
    /// The port the tenant sidecar sends its derived hostname to. A Box created before the
    /// Kitchen passed `--port` has Sandcastle's default, not T3's.
    pub default_port: Option<u16>,
    /// When it was created. `None` from an `sc` that does not print it (before #472 MVP-C).
    pub created_at: Option<laravel::time::Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MachineState {
    Running,
    Stopped,
}

/// `sc` did not do what was asked. `output` is what it printed, for a job's log.
#[derive(Debug, thiserror::Error)]
#[error("{what}")]
pub struct ScFailed {
    pub what: String,
    pub output: String,
}

pub async fn running(machine: &str) -> laravel::Result<bool> {
    Ok(machines()
        .await?
        .iter()
        .any(|item| item.name == machine && item.state == MachineState::Running))
}

/// The Machines of the Launch Project: one `sc ls`. Each answer is kept ([`kept`]), and so is a
/// failure, for pages that must not wait for Sandcastle.
pub async fn machines() -> laravel::Result<Vec<Machine>> {
    let asked_at = Timestamp::from(laravel::now());
    let listed = listed().await;
    let ended = Ended {
        asked_at,
        finished_at: Timestamp::from(laravel::now()),
    };
    if let Err(error) = keep(listed.as_deref().ok(), ended).await {
        tracing::warn!(%error, "the Machines' listing was not kept");
    }

    listed
}

async fn listed() -> laravel::Result<Vec<Machine>> {
    #[derive(Deserialize)]
    struct Payload {
        listings: Vec<Listing>,
    }
    #[derive(Deserialize)]
    struct Listing {
        entries: Vec<Entry>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        name: String,
        kind: String,
        state: Option<String>,
        #[serde(rename = "privateIP")]
        private_ip: Option<String>,
        #[serde(rename = "publicHostnames", default)]
        public_hostnames: Vec<String>,
        #[serde(rename = "defaultPort", default)]
        default_port: Option<u16>,
        #[serde(rename = "createdAt", default)]
        created_at: Option<String>,
    }

    let project = project()?;
    let result = sc(["ls", "--json", &project]).timeout(30.seconds()).run().await?;
    if result.failed() {
        return Err(ScFailed {
            what: format!("Sandcastle did not answer `sc ls --json {project}`"),
            output: format!("{}{}", result.output(), result.error_output()),
        }
        .into());
    }
    let payload: Payload = serde_json::from_str(&result.output()).map_err(|error| ScFailed {
        what: format!("`sc ls --json {project}` did not print the listing the Kitchen reads: {error}"),
        output: String::new(),
    })?;

    Ok(payload
        .listings
        .into_iter()
        .flat_map(|listing| listing.entries)
        .filter(|entry| entry.kind == "machine")
        .map(|entry| Machine {
            name: entry.name,
            state: if entry.state.as_deref() == Some("running") {
                MachineState::Running
            } else {
                MachineState::Stopped
            },
            private_ip: entry.private_ip.filter(|ip| !ip.is_empty()),
            public_hostnames: entry.public_hostnames,
            default_port: entry.default_port,
            created_at: entry.created_at.and_then(|at| at.parse().ok()),
        })
        .collect())
}

/// What `sc ls` last answered, kept in the database cache store, which the server, the queue
/// worker and the scheduler share. Every [`machines`] updates it, so the `t3-attention` tick and
/// each job that lists the Machines keep it current.
#[derive(Debug, Clone, Default)]
pub struct Kept {
    /// `None` before `sc ls` answered once.
    pub machines: Option<Vec<Machine>>,
    pub observed_at: Option<Timestamp>,
    /// When `sc ls` was last asked for a listing that failed, if that was after `observed_at`.
    pub failed_at: Option<Timestamp>,
    /// When the newest of the kept listing and the last failure ended.
    pub finished_at: Option<Timestamp>,
}

impl Kept {
    /// How many seconds ago `sc ls` answered.
    pub fn age(&self) -> Option<i64> {
        self.observed_at.map(seconds_since)
    }

    /// Whether a listing is worth asking for: no listing or failure ended in the last
    /// [`KEPT_FRESH_SECONDS`]. It is measured from when they ended, since one `sc ls` may take
    /// up to 30 seconds.
    pub fn due(&self) -> bool {
        self.finished_at
            .is_none_or(|at| seconds_since(at) >= KEPT_FRESH_SECONDS)
    }
}

/// One answer of `sc ls`, as it is stored. `observed_at` is when it was asked for, so that of two
/// listings that overlap the one asked for later is kept; `finished_at` is when it ended.
#[derive(Serialize, Deserialize)]
struct Listed {
    machines: Vec<Machine>,
    observed_at: Timestamp,
    finished_at: Timestamp,
}

/// When one `sc ls` was asked for and when it ended. A failure is stored as this.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Ended {
    asked_at: Timestamp,
    finished_at: Timestamp,
}

/// A kept listing younger than this is not asked for again.
pub const KEPT_FRESH_SECONDS: i64 = 15;
const STORE: &str = "database";
/// How long one refresh may hold its lock: `sc ls` times out after 30 seconds.
const REFRESH_LEASE_SECONDS: i64 = 40;
/// How long one write of a listing may hold its lock: its read and its write may each wait SQLite's
/// busy timeout of 10 seconds (`config::database`), and a lease that ended while one waits would
/// let another writer in.
const KEEP_LEASE_SECONDS: i64 = 30;
/// How long a listing waits for another's write before it is not kept.
const KEEP_WAIT_SECONDS: i64 = 2;

fn kept_key() -> laravel::Result<String> {
    Ok(format!("sc-listing:{}", project()?))
}

fn failed_key(key: &str) -> String {
    format!("{key}:failed")
}

/// What a job that just stopped, started or deleted a Machine noted of it, kept until a listing
/// asked for after it comes in.
fn noted_key(key: &str) -> String {
    format!("{key}:noted")
}

/// A Machine's state as a job left it: `None` when it deleted the Machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Noted {
    machine: String,
    state: Option<MachineState>,
    at: Timestamp,
}

/// Notes that a job just left the Machine `name` in `state` (`None`: deleted), so the kept
/// listing shows it at once and the Dashboard's stream sends the card within its next frame
/// (#567), before `sc ls` is asked again. A listing asked for after the note replaces it; one
/// asked for before it never writes back the old state. A note that cannot be written is only
/// logged: the next listing brings the state.
pub async fn note(name: &str, state: Option<MachineState>) {
    let noted = async {
        let store = cache::store(STORE)?;
        let key = kept_key()?;
        store
            .lock(&format!("{key}:keeping"), KEEP_LEASE_SECONDS.seconds())
            .block(KEEP_WAIT_SECONDS.seconds())
            .get(|| async {
                let observed_at = store
                    .get::<Listed>(&key)
                    .await
                    .unwrap_or(None)
                    .map(|listed| listed.observed_at);
                let mut notes: Vec<Noted> = store.get(&noted_key(&key)).await.unwrap_or(None).unwrap_or_default();
                notes.retain(|note| note.machine != name && observed_at.is_none_or(|at| note.at > at));
                notes.push(Noted {
                    machine: name.to_owned(),
                    state,
                    at: Timestamp::from(laravel::now()),
                });
                store.put(&noted_key(&key), notes, 7.days()).await
            })
            .await
    };
    if let Err(error) = noted.await {
        tracing::warn!(machine = name, %error, "a Machine's new state was not noted for the Dashboard");
    }
}

/// When the last `sc ls` ended, whichever listing was kept: an older listing that ends last is not
/// kept, but it still ended, and [`Kept::due`] counts from it.
fn ended_key(key: &str) -> String {
    format!("{key}:ended")
}

fn seconds_since(at: Timestamp) -> i64 {
    Timestamp::from(laravel::now()).duration_since(at).as_secs()
}

/// Keeps a listing, or when a failed one was asked for and ended, and every end. A failure is kept
/// under a key of its own, so it never writes back a listing it read, and a listing or failure
/// replaces the kept one only when it was asked for later. Each read, compare and write holds a
/// short lock, so of two listings or failures that end together the older one never writes last. One that does not get the lock
/// within [`KEEP_WAIT_SECONDS`] is not kept: another writer held it that long.
async fn keep(listed: Option<&[Machine]>, ended: Ended) -> laravel::Result<()> {
    let store = cache::store(STORE)?;
    let key = kept_key()?;
    let kept = store
        .lock(&format!("{key}:keeping"), KEEP_LEASE_SECONDS.seconds())
        .block(KEEP_WAIT_SECONDS.seconds())
        .get(|| async {
            let last_end: Option<Timestamp> = store.get(&ended_key(&key)).await.unwrap_or(None);
            if last_end.is_none_or(|at| at < ended.finished_at) {
                store.put(&ended_key(&key), ended.finished_at, 7.days()).await?;
            }
            let Some(machines) = listed else {
                let failed: Option<Ended> = store.get(&failed_key(&key)).await.unwrap_or(None);
                if failed.is_some_and(|failed| failed.asked_at >= ended.asked_at) {
                    return Ok(());
                }
                return store.put(&failed_key(&key), ended, 7.days()).await;
            };
            let kept: Option<Listed> = store.get(&key).await.unwrap_or(None);
            if kept.is_some_and(|kept| kept.observed_at >= ended.asked_at) {
                return Ok(());
            }
            let listed = Listed {
                machines: machines.to_vec(),
                observed_at: ended.asked_at,
                finished_at: ended.finished_at,
            };
            store.put(&key, &listed, 7.days()).await
        })
        .await;
    match kept {
        Err(error) if error.is::<cache::LockTimeout>() => Ok(()),
        kept => kept,
    }
}

/// The listing `sc ls` last gave, with its age, from the cache alone: Sandcastle is not asked.
/// A Kitchen without a Launch Project has none.
pub async fn kept() -> laravel::Result<Kept> {
    let Ok(key) = kept_key() else {
        return Ok(Kept::default());
    };
    let store = cache::store(STORE)?;
    // A listing or failure of another shape, from before a deploy, is none.
    let listed: Option<Listed> = store.get(&key).await.unwrap_or(None);
    let failed: Option<Ended> = store.get(&failed_key(&key)).await.unwrap_or(None);
    let observed_at = listed.as_ref().map(|listed| listed.observed_at);
    let notes: Vec<Noted> = store.get(&noted_key(&key)).await.unwrap_or(None).unwrap_or_default();
    let listed = listed.map(|mut listed| {
        for note in notes.iter().filter(|note| note.at > listed.observed_at) {
            match note.state {
                Some(state) => listed
                    .machines
                    .iter_mut()
                    .filter(|machine| machine.name == note.machine)
                    .for_each(|machine| machine.state = state),
                None => listed.machines.retain(|machine| machine.name != note.machine),
            }
        }
        listed
    });
    let last_end: Option<Timestamp> = store.get(&ended_key(&key)).await.unwrap_or(None);
    let finished_at = listed
        .as_ref()
        .map(|listed| listed.finished_at)
        .max(failed.map(|failed| failed.finished_at))
        .max(last_end);

    Ok(Kept {
        machines: listed.map(|listed| listed.machines),
        observed_at,
        failed_at: failed
            .map(|failed| failed.asked_at)
            .filter(|failed| observed_at.is_none_or(|observed| *failed > observed)),
        finished_at,
    })
}

/// Lists the Machines in the background, so that [`kept`] is current soon. One listing runs at a
/// time across the Kitchen's processes: its cache lock is held until it ends, or for
/// [`REFRESH_LEASE_SECONDS`] at most.
pub fn refresh_behind() -> laravel::Result<()> {
    task::background(async move {
        let lock = cache::store(STORE)?.lock(&format!("{}:refreshing", kept_key()?), REFRESH_LEASE_SECONDS.seconds());
        // A failure is kept by `machines` itself.
        lock.get(|| async {
            let _ = machines().await;
            Ok(())
        })
        .await?;
        Ok(())
    })
}

/// `sc create`: a new Machine from an image, with what it gets from its host. Its default port
/// is T3's, which the tenant sidecar serves at the Box's own hostname. A create with host
/// access that cannot start removes what it made, so it may be tried again with less.
pub fn create(name: &BoxName, image: &str, access: HostAccess) -> laravel::Result<Process> {
    Ok(sc(create_arguments(name, image, access)?).timeout(10.minutes()))
}

/// [`create`] for a Box for a link (#613): `--no-shared-volumes`, so the Box mounts no volume
/// another Box can read or write. Every Launch of such a Box then asks [`shared_volumes`].
pub fn create_without_shared_volumes(name: &BoxName, image: &str, access: HostAccess) -> laravel::Result<Process> {
    let mut arguments = create_arguments(name, image, access)?;
    arguments.push("--no-shared-volumes".to_owned());

    Ok(sc(arguments).timeout(10.minutes()))
}

fn create_arguments(name: &BoxName, image: &str, access: HostAccess) -> laravel::Result<Vec<String>> {
    let mut arguments = vec![
        "create".to_owned(),
        path(name)?,
        "--image".to_owned(),
        image.to_owned(),
        "--port".to_owned(),
        T3_PORT.to_string(),
    ];
    for (given, flag) in [
        (access.nesting, "--nesting"),
        (access.kvm, "--kvm"),
        (access.vsock, "--vsock"),
    ] {
        if given {
            arguments.push(flag.to_owned());
        }
    }

    Ok(arguments)
}

/// What `sc shared-volumes <machine> --json` says a Machine mounts: every storage volume, shared
/// or not.
#[derive(Debug, Clone, Deserialize)]
pub struct SharedVolumes {
    /// The Machine was created with `--no-shared-volumes`, and later commands keep it so.
    pub no_shared_volumes: bool,
    pub mounts: Vec<Mount>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Mount {
    pub device: String,
    pub source: String,
    pub path: String,
    pub readonly: bool,
    /// The Machine's own scratch volume, as Sandcastle names it. An `sc` that does not say is
    /// taken as no.
    #[serde(default)]
    pub own_scratch: bool,
}

/// Asks Sandcastle, never the Box, what the Box's Machine mounts.
pub async fn shared_volumes(name: &BoxName) -> laravel::Result<SharedVolumes> {
    let result = sc(["shared-volumes".to_owned(), path(name)?, "--json".to_owned()])
        .timeout(30.seconds())
        .run()
        .await?;
    if result.failed() {
        return Err(ScFailed {
            what: "Sandcastle did not say what the Box mounts".to_owned(),
            output: format!("{}{}", result.output(), result.error_output()),
        }
        .into());
    }

    serde_json::from_str(&result.output()).map_err(|error| {
        ScFailed {
            what: format!("`sc shared-volumes --json` printed no list of mounts: {error}"),
            output: String::new(),
        }
        .into()
    })
}

/// `sc create --bare --no-scratch`: a Machine from an image that nothing connects to, made only
/// so that the storage pool unpacks the image before the first Launch from it does (#570). Bare,
/// `sc` waits for no cloud-init and no sshd.
pub fn create_throwaway(name: &BoxName, image: &str) -> laravel::Result<Process> {
    Ok(sc([
        "create".to_owned(),
        path(name)?,
        "--image".to_owned(),
        image.to_owned(),
        "--bare".to_owned(),
        "--no-scratch".to_owned(),
    ])
    .timeout(10.minutes()))
}

/// `sc start`: starts a stopped Machine.
pub fn start(name: &BoxName) -> laravel::Result<Process> {
    Ok(sc(["start".to_owned(), path(name)?]).timeout(5.minutes()))
}

/// `sc stop`: stops a running Machine; it keeps its disk.
pub fn stop(name: &BoxName) -> laravel::Result<Process> {
    Ok(sc(["stop".to_owned(), path(name)?]).timeout(5.minutes()))
}

/// `sc delete --yes`: deletes the Machine and everything on it.
pub fn delete(name: &BoxName) -> laravel::Result<Process> {
    Ok(sc(["delete".to_owned(), path(name)?, "--yes".to_owned()]).timeout(5.minutes()))
}

/// An image alias of the Launch Project, as `sc image alias list --json` names it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ImageAlias {
    pub name: String,
    /// The full fingerprint of the image it names.
    pub fingerprint: String,
    pub description: String,
}

/// The image aliases of the Launch Project: `sc image alias list` there. An image with several
/// aliases is listed once per alias.
pub async fn image_aliases() -> laravel::Result<Vec<ImageAlias>> {
    let result = sc([
        "image".to_owned(),
        "alias".to_owned(),
        "list".to_owned(),
        "--project".to_owned(),
        project_name()?,
        "--json".to_owned(),
    ])
    .timeout(30.seconds())
    .run()
    .await?;
    if result.failed() {
        return Err(ScFailed {
            what: "Sandcastle did not list the Launch Project's image aliases".to_owned(),
            output: format!("{}{}", result.output(), result.error_output()),
        }
        .into());
    }

    serde_json::from_str(&result.output()).map_err(|error| {
        ScFailed {
            what: format!("`sc image alias list --json` printed no list of aliases: {error}"),
            output: String::new(),
        }
        .into()
    })
}

/// An image of the Launch Project, as `sc image list --all --json` names it: `name` is its first
/// alias, empty for an image without one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    #[serde(default)]
    pub name: String,
    pub fingerprint: String,
    pub created_at: laravel::time::Timestamp,
    #[serde(default)]
    pub description: String,
}

/// Every image of the Launch Project, those without an alias too: `sc image list --all` there.
pub async fn images() -> laravel::Result<Vec<Image>> {
    let result = sc([
        "image".to_owned(),
        "list".to_owned(),
        "--all".to_owned(),
        "--project".to_owned(),
        project_name()?,
        "--json".to_owned(),
    ])
    .timeout(30.seconds())
    .run()
    .await?;
    if result.failed() {
        return Err(ScFailed {
            what: "Sandcastle did not list the Launch Project's images".to_owned(),
            output: format!("{}{}", result.output(), result.error_output()),
        }
        .into());
    }

    serde_json::from_str(&result.output()).map_err(|error| {
        ScFailed {
            what: format!("`sc image list --all --json` printed no list of images: {error}"),
            output: String::new(),
        }
        .into()
    })
}

/// An instance of the Launch Project and what it uses now, as `sc stats --json` reports it. The
/// numbers are absent for an instance that does not run.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceUsage {
    pub name: String,
    pub state: String,
    pub cpu_usage_ns: Option<i64>,
    /// CPU time available per second, in nanoseconds; 0 when Incus does not say.
    pub cpu_allowance_ns: Option<i64>,
    pub memory_usage_bytes: Option<i64>,
    pub memory_limit_bytes: Option<i64>,
    pub memory_peak_bytes: Option<i64>,
    /// Absent where Sandcastle did not know them (#427).
    pub processes: Option<i64>,
    pub disk_read_bytes: Option<i64>,
    pub disk_write_bytes: Option<i64>,
    pub network_rx_bytes: Option<i64>,
    pub network_tx_bytes: Option<i64>,
}

/// CPU and memory of every instance of the Launch Project: one `sc stats` there.
pub async fn usage() -> laravel::Result<Vec<InstanceUsage>> {
    let project = project_name()?;
    let result = sc([
        "stats".to_owned(),
        "--project".to_owned(),
        project.clone(),
        "--json".to_owned(),
    ])
    .timeout(30.seconds())
    .run()
    .await?;
    if result.failed() {
        return Err(ScFailed {
            what: format!("Sandcastle did not answer `sc stats --project {project} --json`"),
            output: format!("{}{}", result.output(), result.error_output()),
        }
        .into());
    }

    serde_json::from_str(&result.output()).map_err(|error| {
        ScFailed {
            what: format!("`sc stats --json` did not print the usage the Kitchen reads: {error}"),
            output: String::new(),
        }
        .into()
    })
}

/// `sc image save`: publishes the stopped Machine's disk as an image of the Launch Project under
/// `image`. An image of that alias is replaced, so a bake saves under a new name each time.
pub fn save_image(name: &BoxName, image: &str) -> laravel::Result<Process> {
    Ok(sc(["image".to_owned(), "save".to_owned(), path(name)?, image.to_owned()]).timeout(20.minutes()))
}

/// `sc image rm`: deletes the Launch Project's image of this alias, or of this full fingerprint.
pub fn remove_image(image: &str) -> laravel::Result<Process> {
    Ok(sc([
        "image".to_owned(),
        "rm".to_owned(),
        image.to_owned(),
        "--project".to_owned(),
        project_name()?,
    ])
    .timeout(2.minutes()))
}

/// `sc image alias set`: points the alias `alias` of the Launch Project at the image `target`,
/// with `description`. Sandcastle creates the alias or moves it in one update, so a Launch at any
/// moment finds the old image or the new one, never none.
pub fn move_alias(alias: &str, target: &str, description: &str) -> laravel::Result<Process> {
    Ok(sc([
        "image".to_owned(),
        "alias".to_owned(),
        "set".to_owned(),
        alias.to_owned(),
        target.to_owned(),
        "--description".to_owned(),
        description.to_owned(),
        "--project".to_owned(),
        project_name()?,
    ])
    .timeout(2.minutes()))
}

/// `sc image alias rm`: removes the alias `alias` of the Launch Project and keeps the image it
/// names, with its other aliases.
pub fn remove_alias(alias: &str) -> laravel::Result<Process> {
    Ok(sc([
        "image".to_owned(),
        "alias".to_owned(),
        "rm".to_owned(),
        alias.to_owned(),
        "--project".to_owned(),
        project_name()?,
    ])
    .timeout(2.minutes()))
}

/// `sc image build filter --json`: splits a build's selected names by Docker's ignore rules,
/// with Moby's own matcher (#472). `input` is its JSON, `{"recipe", "paths", "ignore_rules"}`,
/// given on stdin. It runs on the Kitchen's Machine and reaches no Box.
pub fn image_build_filter(input: Vec<u8>) -> Process {
    sc(["image", "build", "filter", "--json"])
        .input(input)
        .timeout(30.seconds())
}

/// `sc connect -q <box> -- <export>` piped into `sc image build package --out <out> --arch
/// <arch> --json` on the Kitchen's Machine: the root filesystem `export` prints, packaged as a
/// Machine image with the canonical templates. The pipe fails when either side does. The JSON of
/// the package is the only stdout.
pub fn export_and_package(name: &BoxName, export: &str, out: &str, arch: &str) -> laravel::Result<Process> {
    let config = laravel::config();
    let sc_bin = config.section::<Launch>().sc_bin.clone();

    Ok(Process::new([
        "bash".to_owned(),
        "-o".to_owned(),
        "pipefail".to_owned(),
        "-c".to_owned(),
        r#""$0" connect -q "$1" -- "$2" | "$0" image build package --out "$3" --arch "$4" --json"#.to_owned(),
        sc_bin,
        path(name)?,
        export.to_owned(),
        out.to_owned(),
        arch.to_owned(),
    ])
    .without_inheriting_env()
    .envs(kept_environment())
    .timeout(20.minutes()))
}

/// `sc image import <dir> --alias <alias> --description <text> --json`: imports the packaged
/// image privately into the Launch Project with the Kitchen's own project certificate. An image
/// the project holds under the same fingerprint is reused. A package of the same export has
/// another fingerprint, so the build key's alias, never a fingerprint, is the cache.
pub fn image_import(dir: &str, alias: &str, description: &str) -> laravel::Result<Process> {
    Ok(sc([
        "image".to_owned(),
        "import".to_owned(),
        dir.to_owned(),
        "--alias".to_owned(),
        alias.to_owned(),
        "--description".to_owned(),
        description.to_owned(),
        "--project".to_owned(),
        project_name()?,
        "--json".to_owned(),
    ])
    .timeout(20.minutes()))
}

/// One Dockerfile image build on the image build service (#472), for
/// [`image_build_remote`]. Nothing in it is a secret.
pub struct RemoteBuild<'a> {
    /// The directory `sc-adm image-build enroll` wrote; `sc` reads it.
    pub service: &'a str,
    pub key: &'a str,
    /// The repository path of the Dockerfile.
    pub recipe: &'a str,
    pub commit: &'a str,
    pub repository_id: u64,
    /// The same id answers the same build again.
    pub request_id: &'a str,
    pub arch: &'a str,
    /// Where `sc` writes `result.json` and the split image.
    pub out: &'a str,
    /// Build it again even when the service has the key's image.
    pub refresh: bool,
}

/// `sc image build remote`: hands the build to the image build service and follows its log. The
/// context tar goes on stdin (`.input(..)`). It prints its own steps (`-- `), its refusals (`!! `)
/// and the worker's build output, and writes `<out>/result.json`, with the split image beside it
/// when the build worked.
pub fn image_build_remote(build: &RemoteBuild) -> Process {
    let mut arguments = vec![
        "image".to_owned(),
        "build".to_owned(),
        "remote".to_owned(),
        "--service".to_owned(),
        build.service.to_owned(),
        "--key".to_owned(),
        build.key.to_owned(),
        "--recipe".to_owned(),
        build.recipe.to_owned(),
        "--commit".to_owned(),
        build.commit.to_owned(),
        "--repository-id".to_owned(),
        build.repository_id.to_string(),
        "--request-id".to_owned(),
        build.request_id.to_owned(),
        "--arch".to_owned(),
        build.arch.to_owned(),
        "--out".to_owned(),
        build.out.to_owned(),
    ];
    if build.refresh {
        arguments.push("--refresh".to_owned());
    }

    sc(arguments)
}

/// `sc image build service cancel`: stops the service's build of `request_id` for the repository
/// `repository_id`. It succeeds also when nothing runs.
pub fn image_build_cancel(service: &str, repository_id: u64, request_id: &str) -> Process {
    sc([
        "image".to_owned(),
        "build".to_owned(),
        "service".to_owned(),
        "cancel".to_owned(),
        "--service".to_owned(),
        service.to_owned(),
        "--repository-id".to_owned(),
        repository_id.to_string(),
        "--request-id".to_owned(),
        request_id.to_owned(),
    ])
    .timeout(2.minutes())
}

/// The Launch Project's name: the last segment of its Sandcastle Path.
fn project_name() -> laravel::Result<String> {
    let project = project()?;

    Ok(project.rsplit('/').next().unwrap_or(&project).to_owned())
}

/// `sc connect -q <box> -- <command>`: one shell command on the Box as its login user. The
/// command reaches the Box's shell as written; give stdin with `.input(..)`. With `-q` the
/// command's stdout is the Box's alone, and `sc`'s own lines are on stderr.
pub fn connect(name: &BoxName, command: &str) -> laravel::Result<Process> {
    Ok(sc([
        "connect".to_owned(),
        "-q".to_owned(),
        path(name)?,
        "--".to_owned(),
        command.to_owned(),
    ]))
}

/// `sc connect -q <box> -- <command>` with the file `stdin` as its standard input, read as it
/// goes: a payload of hundreds of megabytes never passes through the Kitchen's memory, which
/// `.input(..)` would need. `sh` opens the file; its path is in the environment, not the script.
pub fn connect_from_file(name: &BoxName, command: &str, stdin: &std::path::Path) -> laravel::Result<Process> {
    let config = laravel::config();
    let arguments = [
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        r#"exec "$0" "$@" < "$KITCHEN_STDIN_FILE""#.to_owned(),
        config.section::<Launch>().sc_bin.clone(),
        "connect".to_owned(),
        "-q".to_owned(),
        path(name)?,
        "--".to_owned(),
        command.to_owned(),
    ];

    Ok(Process::new(arguments)
        .without_inheriting_env()
        .envs(kept_environment())
        .env("KITCHEN_STDIN_FILE", stdin.as_os_str()))
}

/// `box.sh pair` on the Box: prints a new T3 pairing link, valid for `ttl` (T3's form, such as
/// `15m`) and labelled `label` and a unique suffix, and changes nothing else. Its output holds the
/// link's token. A Box script older than #424 ignores both and gives a 15-minute link.
pub fn pair(name: &BoxName, ttl: &str, label: &str) -> laravel::Result<Process> {
    let command = format!(
        "bash ~/.kitchen-setup/box/box.sh pair {} {} 2>&1",
        single_quoted(ttl),
        single_quoted(label)
    );
    Ok(connect(name, &command)?.timeout(2.minutes()))
}

/// Turns on T3's linked environments on a Box, with the `jq` write of `box.sh`'s t3 step: T3 takes
/// a T3 hub link only with them on at both ends (#447). Prints `already` when they were on, `on`
/// when it turned them on, and the reason on a failure. T3 rereads the file, so it needs no restart.
pub fn allow_linked_environments(name: &BoxName) -> laravel::Result<Process> {
    Ok(connect(name, ALLOW_LINKED_ENVIRONMENTS)?.timeout(30.seconds()))
}

const ALLOW_LINKED_ENVIRONMENTS: &str = r#"f=$HOME/.t3/userdata/settings.json
on() { jq -e '.linkedEnvironmentsEnabled == true' "$f" >/dev/null 2>&1; }
on && { echo already; exit 0; }
command -v jq >/dev/null || { echo 'the Box has no jq'; exit 1; }
mkdir -p "${f%/*}" || { echo "${f%/*} cannot be written"; exit 1; }
# Two links at once write one file: the second waits, then finds them on.
if command -v flock >/dev/null; then
  exec 9>"${f%/*}/.kitchen-linked-environments.lock" && flock -w 20 9 || { echo "$f is held by another write"; exit 1; }
  on && { echo already; exit 0; }
fi
new=$(mktemp) || { echo 'no temporary file'; exit 1; }
if { cat "$f" 2>/dev/null || true; } | jq -s '(.[0] // {}) | if type == "object" then . else error("not an object") end | .linkedEnvironmentsEnabled = true' > "$new" 2>/dev/null; then
  touch "$f" && chmod 600 "$f" && cat "$new" > "$f" || { rm -f "$new"; echo "$f cannot be written"; exit 1; }
  rm -f "$new"; echo on
else
  rm -f "$new"; echo "$f is not a JSON object"; exit 1
fi"#;

/// `t3 environment list --json` on a T3 hub (#445): the environments the hub's T3 links to.
pub fn environment_list(hub: &BoxName) -> laravel::Result<Process> {
    Ok(connect(hub, ". ~/.kitchen-setup/shell.sh && t3 environment list --json")?.timeout(30.seconds()))
}

/// `t3 environment link <url>` on a T3 hub, at T3's `access`. The pairing code is read from stdin,
/// so it is in no command line the Kitchen runs: give it with `.input(..)`. T3's words go to
/// stdout.
pub fn environment_link(hub: &BoxName, url: &str, access: &str) -> laravel::Result<Process> {
    let command = format!(
        ". ~/.kitchen-setup/shell.sh && IFS= read -r code && t3 environment link {} --pairing-code \"$code\" --access {} 2>&1",
        single_quoted(url),
        single_quoted(access)
    );
    Ok(connect(hub, &command)?.timeout(1.minutes()))
}

/// `t3 environment unlink <id>` on a T3 hub: forgets the link and ends its session on the other
/// end when that answers.
pub fn environment_unlink(hub: &BoxName, environment_id: &str) -> laravel::Result<Process> {
    let command = format!(
        ". ~/.kitchen-setup/shell.sh && t3 environment unlink {} 2>&1",
        single_quoted(environment_id)
    );
    Ok(connect(hub, &command)?.timeout(1.minutes()))
}

/// `word` as one word of the Box's shell, whatever it holds.
fn single_quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The Box's Sandcastle Path, which is how every `sc` command names it.
pub fn path(name: &BoxName) -> laravel::Result<String> {
    Ok(format!("{}/{name}", project()?))
}

/// The Launch Project's Sandcastle Path, without a trailing slash.
pub fn project() -> laravel::Result<String> {
    let config = laravel::config();
    let project = config
        .section::<Launch>()
        .project
        .as_deref()
        .map(|project| project.trim_end_matches('/'))
        .filter(|project| !project.is_empty())
        .ok_or_else(|| {
            laravel::Error::msg("KITCHEN_LAUNCH_PROJECT is not set, so the Kitchen has no Launch Project")
        })?;

    Ok(project.to_owned())
}

/// `sc` with the environment it needs and nothing else: `APP_KEY` and the GitHub App's secret
/// stay in the Kitchen.
fn sc<I, S>(arguments: I) -> Process
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let config = laravel::config();
    let mut command = vec![config.section::<Launch>().sc_bin.clone()];
    command.extend(arguments.into_iter().map(Into::into));

    Process::new(command).without_inheriting_env().envs(kept_environment())
}

/// `sc connect` asks the Auth App's cache first and needs a person's login for it. The Kitchen's
/// user has none, its certificate is the credential, so every try would fall back to Incus and
/// write a `sc: slow connect` line into the launch log.
const CONNECT_CACHE: &str = "SANDCASTLE_CONNECT_CACHE";

fn kept_environment() -> impl Iterator<Item = (String, String)> {
    env::vars()
        .filter(|(name, _)| {
            matches!(name.as_str(), "PATH" | "HOME" | "USER" | "LOGNAME" | "LANG" | "TMPDIR")
                || (name.starts_with("SANDCASTLE_") && name != CONNECT_CACHE)
        })
        .chain([(CONNECT_CACHE.to_owned(), "0".to_owned())])
}

/// `sc connect <box>` as a command line for a terminal: the Box's login shell. The framework's
/// process API has no pty, so the web terminal runs this one itself, with the environment every
/// other `sc` call gets.
pub struct Shell {
    pub program: String,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
}

pub fn shell(name: &BoxName) -> laravel::Result<Shell> {
    let mut environment: Vec<(String, String)> = kept_environment().collect();
    environment.push(("TERM".to_owned(), "xterm-256color".to_owned()));

    Ok(Shell {
        program: laravel::config().section::<Launch>().sc_bin.clone(),
        arguments: vec!["connect".to_owned(), path(name)?],
        environment,
    })
}
