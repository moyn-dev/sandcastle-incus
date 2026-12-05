//! Deleting a Box. Its agent sessions are archived to the Kitchen and the archive verified
//! first; only then is its Machine deleted. No verified archive, no delete.
//!
//! Every step converges, so a second run after an interruption anywhere ends where one
//! uninterrupted run would: the Box packs its sessions again, and a verified archive whose Box
//! still exists is replaced by the newer one.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::db;
use laravel::prelude::*;
use laravel::process::{OutputKind, Process, ProcessTimedOut};
use laravel::storage::{self, Bytes};
use laravel::stream::{StreamExt, TryStreamExt, stream};
use sha2::{Digest, Sha256};

use crate::actions::archives;
use crate::actions::brain;
use crate::actions::cleanup::{self, activity};
use crate::actions::given_secrets;
use crate::actions::job_log::{JobLog, Stream};
use crate::actions::jobs::{self, End, Start};
use crate::actions::launch::BoxName;
use crate::actions::sc::{self, MachineState, ScFailed};
use crate::actions::stop;
use crate::jobs::{DeleteBox, DeleteIdleBox};
use crate::models::{Archive, BoxRecord, CleanupMode, Job, JobKind, JobState, PhaseOutcome, User, Work};

/// Where the Box writes its tar, in its login user's home.
const BOX_TAR: &str = "~/.kitchen-archive.tar";

/// Packs the sessions into `BOX_TAR` and prints its sha256 and size. T3's database may be in use,
/// so it is copied with SQLite's backup, never as files. Run with `bash -s`.
const PACK: &str = r#"set -euo pipefail
out="$HOME/.kitchen-archive.tar"
cd "$HOME"
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/.t3/userdata"
db=.t3/userdata/statev2.sqlite
if [ -f "$db" ]; then
  python3 -I -c 'import sqlite3, sys; s = sqlite3.connect("file:" + sys.argv[1] + "?mode=ro", uri=True); d = sqlite3.connect(sys.argv[2]); s.backup(d); d.close()' "$PWD/$db" "$t/$db"
fi
set --
for p in .claude/projects .codex/sessions; do [ -e "$p" ] && set -- "$@" "$p"; done
rm -f "$out"
# A transcript appended to while tar reads it makes tar exit 1; the archive is still whole.
tar -c -f "$out" "$@" -C "$t" .t3 || [ $? -eq 1 ]
printf '%s %s\n' "$(sha256sum < "$out" | cut -d ' ' -f 1)" "$(wc -c < "$out")"
"#;

/// How often the tar is fetched before the delete gives up on it.
const FETCH_TRIES: u32 = 3;

/// zstd's level. JSON lines compress well at any level. The process's output is not held back
/// while the Kitchen compresses, so the level must keep up with the connection, or the backlog
/// grows in the worker's memory.
const LEVEL: i32 = 3;

/// How often the job asks a Box that was just started whether it answers.
const ANSWER_TRIES: u32 = 30;

/// One attempt's time, under the queued job's own limit (`jobs::DeleteBox`).
pub const DEADLINE: Duration = Duration::from_secs(27 * 60);

/// Who asked for the delete. The launcher's is theirs to decide. Cleanup's is conditional, and
/// every condition is asked again when the job runs, because the job may have waited in the queue:
/// Cleanup is still on, the Box is stopped and its record still says its work was pushed, nobody
/// used it since that stop, and its work is all pushed when the Box is asked right before its
/// Machine goes. The note on the record may be older than the Box's last run, so it is not what
/// the delete relies on. A Box this delete started and did not delete is stopped again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskedBy {
    Launcher,
    Cleanup,
}

pub enum Started {
    Deleting(Job),
    /// The Box has an unfinished job; nothing was started.
    Busy(Job),
}

/// Starts deleting a Box: claims it and queues the work. Whether `user` may is the caller's
/// question.
pub async fn start(user: &User, record: &BoxRecord) -> laravel::Result<Started> {
    start_as(AskedBy::Launcher, user, record).await
}

/// Starts Cleanup's delete of a Box, recorded as its launcher's job.
pub async fn start_for_cleanup(launcher: &User, record: &BoxRecord) -> laravel::Result<Started> {
    start_as(AskedBy::Cleanup, launcher, record).await
}

async fn start_as(asked_by: AskedBy, user: &User, record: &BoxRecord) -> laravel::Result<Started> {
    let name = record.name()?;
    let job = match jobs::start(JobKind::Delete, &name, &record.owner, &record.repo, user).await? {
        Start::Started(job) => job,
        Start::Busy(job) => return Ok(Started::Busy(job)),
    };
    let queued = match asked_by {
        AskedBy::Launcher => (DeleteBox { job: job.clone() }).dispatch().await,
        AskedBy::Cleanup => (DeleteIdleBox { job: job.clone() }).dispatch().await,
    };
    if let Err(error) = queued {
        jobs::end(&job, End::failed(None, "The Kitchen could not queue the delete.")).await?;
        return Err(error);
    }

    Ok(Started::Deleting(job))
}

enum Failure {
    /// The delete cannot go on, for a reason the launcher can read. The Box stays.
    Stopped(String),
    /// Something unexpected. The queue runs the job again.
    Error(laravel::Error),
}

impl<E: Into<laravel::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Error(error.into())
    }
}

fn stop<T>(failure: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Stopped(failure.into()))
}

/// Runs one attempt of a delete and records how it ended. Returns an error only for a failure
/// worth a second attempt.
pub async fn run(job: Job, asked_by: AskedBy) -> laravel::Result<()> {
    let Some(job) = Job::find(job.id).await? else {
        return Ok(());
    };
    if !job.state.is_unfinished() {
        return Ok(());
    }
    jobs::begin(&job).await?;

    let mut log = JobLog::open(&job);
    if job.state == JobState::Running {
        log.say("The Kitchen was interrupted during this delete. It runs again from the start; the Box stays until its archive is kept.")
            .await?;
    }

    let mut started = false;
    let attempt = tokio::time::timeout(DEADLINE, delete(&job, asked_by, &mut log, &mut started)).await;
    let deleted = match attempt {
        Ok(deleted) => deleted,
        Err(_) => {
            log.say("!! the delete ran out of time and was stopped").await?;
            stop(format!(
                "The delete took longer than {} minutes and was stopped. The Box stays; deleting again starts over.",
                DEADLINE.as_secs() / 60
            ))
        }
    };
    if deleted.is_err() && started && asked_by == AskedBy::Cleanup {
        stop_again(&job, &mut log).await?;
    }
    let partial = partial_path(&job.machine);
    match deleted {
        Ok(()) => {
            log.end(PhaseOutcome::Done).await?;
            jobs::end(&job, End::done()).await?;
            Ok(())
        }
        Err(Failure::Stopped(failure)) => {
            storage::delete(&partial).await?;
            log.end(PhaseOutcome::Failed).await?;
            jobs::end(&job, End::failed(None, failure)).await?;
            Ok(())
        }
        Err(Failure::Error(error)) => {
            storage::delete(&partial).await?;
            log.say(format!("error: {error}")).await?;
            log.end(PhaseOutcome::Failed).await?;
            Err(error)
        }
    }
}

/// Cleanup found the Box stopped and leaves it stopped.
async fn stop_again(job: &Job, log: &mut JobLog) -> laravel::Result<()> {
    let name: BoxName = job.machine.parse()?;
    log.say("Cleanup started this Box for the delete; stopping it again")
        .await?;
    let stopped = sc::stop(&name)?.run().await;
    if !matches!(&stopped, Ok(result) if result.successful()) {
        log.say("!! it could not be stopped again and keeps running").await?;
    }

    Ok(())
}

/// Why Cleanup may not delete now, if Cleanup was turned down since it queued the delete.
async fn turned_down() -> laravel::Result<Option<&'static str>> {
    Ok((cleanup::mode().await? != CleanupMode::Act)
        .then_some("Cleanup was turned off or set to only report, so it did not delete the Box. It stays."))
}

/// `started` is set once this attempt has started the Box's Machine.
async fn delete(job: &Job, asked_by: AskedBy, log: &mut JobLog, started: &mut bool) -> Result<(), Failure> {
    let name: BoxName = job.machine.parse()?;

    log.begin(1, "machine").await?;
    let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(name.as_str())).await? else {
        log.say("the Box's record is gone: it was deleted").await?;
        log.outcome(PhaseOutcome::Already);
        return Ok(());
    };
    if asked_by == AskedBy::Cleanup {
        if let Some(why) = turned_down().await? {
            return stop(why);
        }
        if record.work_since_launch() != Some(Work::Clean) {
            log.say("its record does not say any more that its work was pushed when it stopped")
                .await?;
            return stop(
                "The Box was launched or stopped again since Cleanup decided, so Cleanup did not delete it. It stays.",
            );
        }
    }
    let machines = match sc::machines().await {
        Ok(machines) => machines,
        Err(error) => {
            let Some(failed) = error.downcast_ref::<ScFailed>() else {
                return Err(error.into());
            };
            log.say(&failed.what).await?;
            log.say(&failed.output).await?;
            return stop("Sandcastle did not list the Launch Project's Machines. Nothing was deleted.");
        }
    };
    match machines.iter().find(|machine| machine.name == name.as_str()) {
        None => {
            log.say("not on Sandcastle").await?;
            log.outcome(PhaseOutcome::Already);
            return finish(job, &record, &name, log).await;
        }
        Some(machine) if machine.state == MachineState::Running && asked_by == AskedBy::Cleanup => {
            log.say("running: someone started it, or an earlier attempt of this delete did")
                .await?;
            return stop("Cleanup deletes only a stopped Box, and this one runs. It stays.");
        }
        Some(machine) if machine.state == MachineState::Running => {
            log.say("running").await?;
            log.outcome(PhaseOutcome::Already);
        }
        Some(_) => {
            log.say("stopped; starting it, because its sessions are read from a running Box")
                .await?;
            *started = true;
            if run_logged(sc::start(&name)?, log).await? != Some(0) {
                let kept = "The Box could not be started, so its sessions could not be archived. It stays.";
                if asked_by == AskedBy::Cleanup {
                    return not_read(&record, log, "the Box could not be started", kept).await;
                }
                return stop(kept);
            }
        }
    }
    if !answers(&name).await? {
        let kept = "The Box does not answer `sc connect`, so its sessions could not be archived. It stays.";
        if asked_by == AskedBy::Cleanup {
            return not_read(&record, log, "the Box did not answer `sc connect`", kept).await;
        }
        return stop(kept);
    }
    if asked_by == AskedBy::Cleanup {
        match used_since_stop(&record, &name).await? {
            SinceStop::Unused => cleanup::forget_failed_readings(name.as_str()).await?,
            SinceStop::Used => {
                cleanup::forget_failed_readings(name.as_str()).await?;
                log.say("someone used the Box after it was stopped; its wait starts again")
                    .await?;
                stop::check_work(&name).await?;
                return stop("Someone used the Box after it was stopped, so Cleanup did not delete it. It stays.");
            }
            // The wait is left as it is, so the next run asks the Box again, up to the limit.
            SinceStop::Unreadable(why) => {
                log.say(format!("its activity could not be read: {why}")).await?;
                return not_read(
                    &record,
                    log,
                    &why,
                    "The Box's activity could not be read, so Cleanup did not delete it. It stays; the next run asks again.",
                )
                .await;
            }
        }
    }

    log.begin(2, "pack").await?;
    let packed = pack(&name, log).await?;
    log.say(format!("{} bytes, sha256 {}", packed.bytes, packed.sha256))
        .await?;

    log.begin(3, "fetch").await?;
    let partial = partial_path(name.as_str());
    let mut fetched = false;
    for attempt in 1..=FETCH_TRIES {
        match fetch(&name, &partial, log).await? {
            Some(got) if got == packed => {
                fetched = true;
                break;
            }
            Some(got) => {
                log.say(format!(
                    "!! try {attempt}: the tar fetched is not the one on the Box: {} bytes, sha256 {}",
                    got.bytes, got.sha256
                ))
                .await?;
            }
            None => log.say(format!("!! try {attempt}: the fetch did not finish")).await?,
        }
    }
    if !fetched {
        return stop(
            "The archive fetched from the Box never matched the one the Box packed. The Box stays, with its sessions.",
        );
    }

    log.begin(4, "verify").await?;
    if verify(&partial).await? != packed {
        return stop("The compressed archive does not decompress to the Box's tar. The Box stays, with its sessions.");
    }
    let bytes = storage::size(&partial).await?;
    log.say(format!("{bytes} bytes compressed; decompresses to the Box's tar"))
        .await?;

    log.begin(5, "keep").await?;
    let file = archive_file(job);
    let kept = Archive::path_of(&file);
    storage::delete(&kept).await?;
    storage::move_to(&partial, &kept).await?;
    let archive = archives::record(&record, &file, bytes, &packed.sha256, packed.bytes).await?;
    for older in Archive::query()
        .filter(Archive::machine.eq(name.as_str()) & Archive::deleted_at.is_null() & Archive::id.ne(archive.id))
        .get()
        .await?
    {
        storage::delete(&older.path()).await?;
        older.delete().await?;
    }
    log.say(format!("archives/{file}")).await?;
    let removed = sc::connect(&name, &format!("rm -f {BOX_TAR}"))?
        .timeout(2.minutes())
        .run()
        .await;
    if !matches!(&removed, Ok(result) if result.successful()) {
        log.say(format!("!! {BOX_TAR} stays on the Box; it goes with it"))
            .await?;
    }

    log.begin(6, "delete").await?;
    if asked_by == AskedBy::Cleanup && stop::check_work(&name).await? != Work::Clean {
        log.say("Work: not pushed, or the Box did not say. Cleanup never deletes such a Box.")
            .await?;
        return stop("The Box holds work that was not pushed, so Cleanup did not delete it. It stays.");
    }
    if asked_by == AskedBy::Cleanup
        && let Some(why) = turned_down().await?
    {
        return stop(why);
    }
    if run_logged(sc::delete(&name)?, log).await? != Some(0) {
        return stop("Sandcastle did not delete the Box. Its archive is kept; deleting again finishes the delete.");
    }

    finish(job, &record, &name, log).await
}

/// Cleanup's delete started or asked the Box and learned nothing of its use: it did not start,
/// did not answer, or its activity could not be read. One count for all three, with `why` saying
/// which, so a Box that never comes up is not started and stopped on every run for good. The Box
/// stays, with `kept` as the job's failure until the limit is reached.
async fn not_read<T>(record: &BoxRecord, log: &mut JobLog, why: &str, kept: &str) -> Result<T, Failure> {
    if cleanup::could_not_read(record, why).await? >= cleanup::UNREADABLE_LIMIT {
        log.say("Cleanup stops asking this Box by itself; its page lists it as needing a person")
            .await?;
        return stop(format!(
            "The Box's activity could not be read {} times in a row, so Cleanup did not delete it and stops asking. It stays until a Kitchen admin has Cleanup ask again.",
            cleanup::UNREADABLE_LIMIT
        ));
    }

    stop(kept)
}

/// What a Box that Cleanup is about to delete says of its use since the stop whose note let the
/// delete start.
enum SinceStop {
    /// The Box answered, and nothing happened on it since.
    Unused,
    /// An agent works on it, or someone used it: it was started and stopped outside the Kitchen
    /// meanwhile.
    Used,
    /// The Box was asked and its answer could not be read, with why. Such a Box is kept: a
    /// reading that failed is never taken as "unused".
    Unreadable(String),
}

async fn used_since_stop(record: &BoxRecord, name: &BoxName) -> laravel::Result<SinceStop> {
    let Some(stopped_at) = record.work_checked_at else {
        return Ok(SinceStop::Used);
    };

    Ok(match activity::read(name).await? {
        activity::Seen::Working => SinceStop::Used,
        activity::Seen::Last(Some(at), _) if at > stopped_at => SinceStop::Used,
        activity::Seen::Last(..) => SinceStop::Unused,
        activity::Seen::Unknown(why) => SinceStop::Unreadable(why),
    })
}

/// The Machine is gone: its newest archive is shown from now on, and the Box's record goes.
/// Showing the archive, handing it what the Box was given and queueing its page are one
/// transaction: when a write of it fails, the archive stays as it was and the next attempt
/// finds it here again.
async fn finish(job: &Job, record: &BoxRecord, name: &BoxName, log: &mut JobLog) -> Result<(), Failure> {
    let pending = Archive::query()
        .filter(Archive::machine.eq(name.as_str()) & Archive::deleted_at.is_null())
        .order_by(Archive::id.desc())
        .first()
        .await?;
    match pending {
        Some(archive) => {
            let id = archive.id;
            let written = db::transaction(async |_tx| {
                let mut archive = archive;
                laravel::model::update!(archive {
                    deleted_at: laravel::now()
                })
                .await?;
                brain::queue(&archive, record.created_at).await?;

                Ok(archive)
            })
            .await;
            let archive = match written {
                Ok(archive) => archive,
                // An error after the commit is the page's own, from a queue that runs it at once.
                Err(error) => match Archive::find(id).await? {
                    Some(archive) if archive.deleted_at.is_some() && brain::queued(&archive).await? => {
                        brain::page_failed_where_it_was_queued(&archive, &error);
                        archive
                    }
                    _ => return Err(error.into()),
                },
            };
            log.say(format!("deleted; its sessions are in archives/{}", archive.file))
                .await?;
        }
        None => match Archive::first_where(Archive::file.eq(archive_file(job))).await? {
            // An earlier attempt of this job finished the archive and was stopped after that.
            Some(archive) => {
                log.say(format!("deleted; its sessions are in archives/{}", archive.file))
                    .await?;
                brain::queue(&archive, record.created_at).await?;
            }
            None => {
                log.say("deleted before its sessions were archived; they went with its Machine")
                    .await?;
                given_secrets::forget_box(name.as_str()).await?;
            }
        },
    }
    BoxRecord::query()
        .filter(BoxRecord::machine.eq(name.as_str()))
        .delete()
        .await?;

    Ok(())
}

/// The archive's name. Every attempt of one job gives the same, so a second attempt replaces
/// what the first stored.
fn archive_file(job: &Job) -> String {
    format!("{}-{}.tar.zst", job.machine, job.created_at.strftime("%Y%m%d-%H%M%S"))
}

/// Where the archive is kept while it is fetched and verified. One delete runs per Box, so the
/// name is the Box's.
fn partial_path(name: &str) -> String {
    format!("archives/partial/{name}.tar.zst")
}

/// What the Box said of its tar, or what arrived of it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tar {
    sha256: String,
    bytes: u64,
}

impl Tar {
    fn parse(line: &str) -> Option<Self> {
        let (sha256, bytes) = line.trim().split_once(' ')?;
        let valid = sha256.len() == 64 && sha256.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));

        Some(Self {
            sha256: valid.then(|| sha256.to_owned())?,
            bytes: bytes.trim().parse().ok()?,
        })
    }
}

#[derive(Default)]
struct Counted {
    hasher: Sha256,
    bytes: u64,
}

impl Counted {
    fn add(&mut self, data: &[u8]) {
        self.hasher.update(data);
        self.bytes += data.len() as u64;
    }

    fn tar(self) -> Tar {
        Tar {
            sha256: self
                .hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            bytes: self.bytes,
        }
    }
}

impl Write for Counted {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.add(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Whether the Box answers `sc connect` within a minute of tries.
async fn answers(name: &BoxName) -> Result<bool, Failure> {
    for attempt in 1..=ANSWER_TRIES {
        let answered = sc::connect(name, "true")?.timeout(2.minutes()).run().await;
        if matches!(&answered, Ok(result) if result.successful()) {
            return Ok(true);
        }
        if attempt < ANSWER_TRIES {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    Ok(false)
}

/// Phase 2: the Box packs its sessions and names the tar's sha256 and size.
async fn pack(name: &BoxName, log: &mut JobLog) -> Result<Tar, Failure> {
    let packed = sc::connect(name, "bash -s")?
        .input(PACK)
        .timeout(10.minutes())
        .run()
        .await;
    let result = match packed {
        Ok(result) => result,
        Err(error) if error.is::<ProcessTimedOut>() => {
            return stop("The Box did not pack its sessions in time. It stays, with them.");
        }
        Err(error) => return Err(error.into()),
    };
    for line in result.error_output().lines() {
        log.say(line).await?;
    }
    if !result.successful() {
        return stop("The Box could not pack its sessions. It stays, with them.");
    }
    let output = result.output();
    match output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .and_then(Tar::parse)
    {
        Some(tar) => Ok(tar),
        None => stop("The Box did not name its archive's sha256 and size. It stays, with its sessions."),
    }
}

/// Phase 3: `sc connect -q <box> -- cat` streams the tar; it is hashed as it arrives and stored
/// compressed. What arrived, or `None` when `sc` did not finish.
async fn fetch(name: &BoxName, path: &str, log: &mut JobLog) -> Result<Option<Tar>, Failure> {
    let mut running = match sc::connect(name, &format!("cat {BOX_TAR}"))?
        .timeout(15.minutes())
        .quietly()
        .start()
    {
        Ok(running) => running,
        Err(error) => {
            log.say(format!("could not run sc: {error}")).await?;
            return stop("The Kitchen could not run `sc`. An operator must check KITCHEN_SC_BIN.");
        }
    };

    let arrived = Arc::new(Mutex::new(Counted::default()));
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let mut chunks = running.chunks();
    let (counted, errors) = (arrived.clone(), stderr.clone());
    let compressed = stream! {
        let mut encoder = match zstd::stream::write::Encoder::new(Vec::new(), LEVEL) {
            Ok(encoder) => encoder,
            Err(error) => {
                yield Err(error);
                return;
            }
        };
        while let Some(output) = chunks.next().await {
            if output.kind() == OutputKind::Stderr {
                errors.lock().unwrap().extend_from_slice(output.bytes());
                continue;
            }
            counted.lock().unwrap().add(output.bytes());
            if let Err(error) = encoder.write_all(output.bytes()) {
                yield Err(error);
                return;
            }
            let ready = std::mem::take(encoder.get_mut());
            if !ready.is_empty() {
                yield Ok(Bytes::from(ready));
            }
        }
        match encoder.finish() {
            Ok(rest) => yield Ok(Bytes::from(rest)),
            Err(error) => yield Err(error),
        }
    };
    storage::write_stream(path, compressed).await?;

    let exit = match running.wait().await {
        Ok(result) => result.exit_code(),
        Err(error) if error.is::<ProcessTimedOut>() => None,
        Err(error) => return Err(error.into()),
    };
    let errors = String::from_utf8_lossy(&stderr.lock().unwrap()).into_owned();
    for line in errors.lines() {
        log.say(line).await?;
    }
    if exit != Some(0) {
        return Ok(None);
    }
    let arrived = std::mem::take(&mut *arrived.lock().unwrap());

    Ok(Some(arrived.tar()))
}

/// Phase 4: the stored file decompressed, as it would be read back.
async fn verify(path: &str) -> laravel::Result<Tar> {
    let mut file = storage::read_stream(path).await?.stream;
    let mut decoder = zstd::stream::write::Decoder::new(Counted::default())?;
    while let Some(chunk) = file.try_next().await? {
        if decoder.write_all(&chunk).is_err() {
            return Ok(Tar {
                sha256: String::new(),
                bytes: 0,
            });
        }
    }
    decoder.flush()?;

    Ok(decoder.into_inner().tar())
}

/// Runs a short `sc` command and writes what it printed to the log. `None` when it was stopped.
async fn run_logged(process: Process, log: &mut JobLog) -> Result<Option<i32>, Failure> {
    let result = match process.run().await {
        Ok(result) => result,
        Err(error) if error.is::<ProcessTimedOut>() => {
            log.say("!! the command did not finish in time and was stopped").await?;
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    log.output(Stream::Stdout, &result.output()).await?;
    log.output(Stream::Stderr, &result.error_output()).await?;
    log.flush().await?;

    Ok(result.exit_code())
}
