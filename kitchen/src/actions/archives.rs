//! Reading, keeping and, when an operator asks for it, expiring the archives of deleted Boxes. An archive is a `.tar.zst` in the
//! Kitchen's storage, read through the framework's filesystem and decompressed here, so the
//! Kitchen's machine needs neither `tar` nor `zstd`.

use std::io::{self, Read};

use laravel::db;
use laravel::model::create;
use laravel::prelude::*;
use laravel::storage::{self, ByteStream, Bytes};
use laravel::stream::StreamExt;
use laravel::time::Timestamp;
use tokio::runtime::Handle;

use laravel::config::filesystems::{DiskConfig, Filesystems};

use crate::actions::agent_sessions::agy;
use crate::actions::agent_sessions::index;
use crate::actions::agent_sessions::native::{self, Native, Store};
use crate::actions::box_usage;
use crate::actions::boxes::{self, Access};
use crate::actions::brain;
use crate::actions::github::GitHubSource;
use crate::actions::given_secrets;
use crate::actions::redact::Redactor;
use crate::actions::session_store;
use crate::actions::transcript::{Entry, Session};
use crate::actions::visibility::Viewer;
use crate::config::archives::Archives;
use crate::models::{Agent, Archive, BoxRecord, User};

/// How much of a transcript's end a page shows.
pub const TRANSCRIPT_LIMIT: u64 = 8_000_000;

/// The archives a page may show: those whose Box is deleted.
pub async fn deleted() -> laravel::Result<Vec<Archive>> {
    Archive::query()
        .filter(Archive::deleted_at.is_not_null())
        .order_by(Archive::deleted_at.desc())
        .get()
        .await
}

/// The deleted Boxes' archives a person may read, each with what the person may do with it, by
/// the rule of [`boxes::decide`]: their own, and those of the repositories [`Viewer::lists`] lets
/// them read. A GitHub that fails to answer hides the others' archives, which
/// [`Viewer::github_error`] says, and fails nothing, so the home page stays up. So does a stored
/// repository that is no name any more: the launcher is known without it, and to anyone else such
/// an archive is not shown.
pub async fn readable_by(viewer: &mut Viewer<'_>) -> laravel::Result<Vec<(Archive, Access)>> {
    let mut readable = Vec::new();
    for archive in deleted().await? {
        let access = match archive.repository() {
            _ if archive.user_id == viewer.user.id => Access::Launcher,
            Ok(repository) => {
                viewer
                    .lists(archive.user_id, archive.audience(), repository.as_ref())
                    .await?
            }
            Err(_) => Access::None,
        };
        if access.can_see() {
            readable.push((archive, access));
        }
    }

    Ok(readable)
}

/// Whether any deleted Box's archive is someone else's, which is when a list of them needs
/// GitHub.
pub async fn any_of_others(user: &User) -> laravel::Result<bool> {
    Archive::query()
        .filter(Archive::deleted_at.is_not_null() & Archive::user_id.ne(user.id))
        .exists()
        .await
}

/// A deleted Box's archive by its id. One whose Box is not deleted yet is not found.
pub async fn find(id: u64) -> laravel::Result<Option<Archive>> {
    Archive::first_where(Archive::id.eq(id) & Archive::deleted_at.is_not_null()).await
}

/// A deleted Box's archive, for its launcher and anyone who can read its repository, with what
/// the person may do with it. To anyone else, and while its Box is not deleted, there is none.
/// The launcher's own needs no repository: a stored one that is no name any more is theirs to
/// open and nobody else's.
pub async fn readable(source: GitHubSource<'_>, user: &User, id: u64) -> laravel::Result<(Archive, Access)> {
    let archive = find(id).await?.or_abort(404)?;
    if archive.user_id == user.id {
        return Ok((archive, Access::Launcher));
    }
    let repository = archive.repository().map_err(|_| laravel::abort(404))?;
    let access = boxes::access(source, user, archive.user_id, archive.audience(), repository.as_ref()).await?;
    if !access.can_see() {
        return Err(laravel::abort(404));
    }

    Ok((archive, access))
}

/// A [`readable`] archive whose file is the person's to download: the Box's own files, not
/// redacted, so for those who reach a Box, its launcher and whoever can write to its repository.
/// To a person who only reads the archive's pages there is no download.
pub async fn downloadable(source: GitHubSource<'_>, user: &User, id: u64) -> laravel::Result<Archive> {
    let (archive, access) = readable(source, user, id).await?;
    if !access.can_reach() {
        return Err(laravel::abort(404));
    }

    Ok(archive)
}

/// The record of an archive the Kitchen has verified, a copy of its Box's record. Its Box is not
/// deleted yet; `deleted_at` stays unset until it is. A capture of the Box becomes this archive:
/// the row is the capture's, with the new file, and the capture's file goes (#436). So one
/// lifetime of a Box is one archive. A new tar starts the index's tries of the file again.
pub async fn record(
    record: &BoxRecord,
    file: &str,
    bytes: u64,
    tar_sha256: &str,
    tar_bytes: u64,
) -> laravel::Result<Archive> {
    let found = match Archive::first_where(Archive::file.eq(file)).await? {
        Some(archive) => Some(archive),
        None => capture_of(record).await?,
    };
    if let Some(mut archive) = found {
        let replaced = (archive.file != file).then(|| archive.path());
        laravel::model::update!(archive {
            file: file,
            bytes: bytes,
            tar_sha256: tar_sha256,
            tar_bytes: tar_bytes,
            launcher_alone: !record.audience().admits_others(),
            fingerprint: None::<String>,
            index_attempts: 0,
            index_error: None::<String>,
            index_retry_at: None::<Timestamp>,
        })
        .await?;
        if let Some(replaced) = replaced {
            storage::delete(&replaced).await?;
        }
        return Ok(archive);
    }

    let (owner, repo) = record.owner_and_repo()?;
    create!(Archive {
        file: file,
        machine: &record.machine,
        box_id: record.id,
        user_id: record.user_id,
        owner: owner,
        repo: repo,
        link_url: record.link_url.clone(),
        kind: &record.kind,
        number: record.number,
        branch: &record.branch,
        title: &record.title,
        launched_at: record.launched_at,
        bytes: bytes,
        tar_sha256: tar_sha256,
        tar_bytes: tar_bytes,
        launcher_alone: !record.audience().admits_others(),
    })
    .await
}

/// The Box's archive while the Box lives: its capture, or what an unfinished delete kept. A row
/// from before Box IDs were kept is found by the Machine's name. A capture set aside because it
/// could not be read is not it ([`set_aside`]).
pub async fn capture_of(record: &BoxRecord) -> laravel::Result<Option<Archive>> {
    Archive::query()
        .filter(
            Archive::deleted_at.is_null()
                & Archive::unreadable.is_null()
                & (Archive::box_id.eq(record.id)
                    | (Archive::box_id.is_null() & Archive::machine.eq(record.machine.as_str()))),
        )
        .order_by(Archive::id.desc())
        .first()
        .await
}

/// The Box's Machine went outside the Kitchen: its capture is its archive from now on, shown and
/// read like a deleted Box's, with what the Box was given handed to it and its page queued in the
/// brain, as the delete does (`delete::finish`). The Box's record stays, as it does for any Box
/// whose Machine is gone.
pub async fn lose(archive: &Archive, record: &BoxRecord) -> laravel::Result<()> {
    let id = archive.id;
    let written = db::transaction(async |_tx| {
        let changed =
            laravel::model::update!(Archive::query().filter(Archive::id.eq(id) & Archive::deleted_at.is_null()) {
                deleted_at: Some(Timestamp::from(laravel::now())),
                lost: true,
            })
            .await?;
        let Some(archive) = Archive::find(id).await? else {
            return Ok(None);
        };
        if changed == 1 {
            brain::queue(&archive, record.created_at).await?;
        }
        end_set_aside(record.id).await?;

        Ok(Some(archive))
    })
    .await;
    match written {
        Ok(_) => Ok(()),
        Err(error) => match Archive::find(id).await? {
            Some(archive) => brain::settle(&archive, error).await,
            None => Err(error),
        },
    }
}

/// The Box's Machine is gone and a new one is about to be made: the old Machine's capture, if
/// there is one, is its archive from now on, so one capture is one Machine's lifetime. So are
/// the captures of it that were set aside.
pub async fn end_lifetime(record: &BoxRecord) -> laravel::Result<()> {
    if let Some(capture) = capture_of(record).await? {
        lose(&capture, record).await?;
        tracing::info!(machine = %record.machine, archive = capture.id, "a Box gets a new Machine; the last one's capture is its archive");
    }
    end_set_aside(record.id).await?;

    Ok(())
}

/// A capture whose stored file cannot be read: no newer snapshot can keep what it had, so it is
/// set aside as it is, file and row, and the next snapshot starts a new capture. It shares its
/// Box's lifetime: when the Box's capture becomes an archive (a delete, a lost Machine, a new
/// Machine), so does it ([`end_set_aside`]), and then the archive rules apply to it. Nothing
/// removes it before. A capture without a Box ID can belong to no Box that runs, so it is a
/// deleted Box's archive at once.
pub async fn set_aside(capture: &Archive, why: &str) -> laravel::Result<()> {
    tracing::warn!(archive = capture.id, file = %capture.file, %why, "a Box's capture cannot be read; it is set aside and a new one starts");
    let rows = Archive::query().filter(Archive::id.eq(capture.id) & Archive::file.eq(&capture.file));
    match capture.box_id {
        Some(_) => laravel::model::update!(rows { unreadable: Some(why) }).await?,
        None => {
            laravel::model::update!(rows {
                unreadable: Some(why),
                deleted_at: Some(Timestamp::from(laravel::now())),
            })
            .await?
        }
    };

    Ok(())
}

/// The lifetime of the Box with this id ended: the captures of it that were set aside are
/// deleted Boxes' archives from now on, and a Link Box's read secret reads nothing more (its
/// record stays when the Machine went outside the Kitchen).
pub async fn end_set_aside(box_id: u64) -> laravel::Result<()> {
    let reading = BoxRecord::query().filter(BoxRecord::id.eq(box_id) & BoxRecord::read_secret_hash.is_not_null());
    laravel::model::update!(reading {
        read_secret_hash: None::<String>,
    })
    .await?;
    laravel::model::update!(Archive::query().filter(
        Archive::box_id.eq(box_id) & Archive::unreadable.is_not_null() & Archive::deleted_at.is_null()
    ) {
        deleted_at: Some(Timestamp::from(laravel::now())),
    })
    .await?;

    Ok(())
}

/// The captures of the Box with this id that were set aside because they could not be read,
/// newest first.
pub async fn set_aside_of(box_id: u64) -> laravel::Result<Vec<Archive>> {
    Archive::query()
        .filter(Archive::box_id.eq(box_id) & Archive::unreadable.is_not_null())
        .order_by(Archive::id.desc())
        .get()
        .await
}

/// What every archive and capture takes in the Kitchen's storage, compressed.
pub async fn stored_bytes() -> laravel::Result<u64> {
    Ok(Archive::query().get().await?.iter().map(|archive| archive.bytes).sum())
}

/// The sessions of every native agent in an archive (`native::NATIVE`), each with its agent.
pub async fn sessions(archive: &Archive) -> laravel::Result<Vec<(Agent, Session)>> {
    read_tar(&archive.path(), |tar| {
        let mut found = Vec::new();
        for entry in tar.entries()? {
            let entry = entry?;
            let header = entry.header();
            if !header.entry_type().is_file() {
                continue;
            }
            let path = entry.path()?.to_string_lossy().into_owned();
            if let Some((native, under)) = Native::at(&path)
                && let Some(session) = native::session(native, under, header.size()?, header.mtime()?)
            {
                found.push((native.agent, session));
            }
        }
        Ok(found)
    })
    .await
}

/// The end of one transcript in an archive, at most `TRANSCRIPT_LIMIT` bytes, as entries,
/// redacted like a running Box's sessions: by shape, and by the values the Kitchen knows
/// ([`Redactor::of_archive`]).
pub async fn transcript(
    archive: &Archive,
    agent: Agent,
    session: &Session,
    known: &Redactor,
) -> laravel::Result<Vec<Entry>> {
    let Some(native) = Native::of(agent) else {
        return Ok(Vec::new());
    };

    Ok(transcript_end(archive, native, session)
        .await?
        .iter()
        .flat_map(|record| native.entries(known, record))
        .collect())
}

/// [`transcript`] for a reader that knows the values itself: every raw record goes through
/// `scrub` first, before it is parsed, so before the parser clips a long text and cuts a value in
/// half. The shape rules follow.
pub async fn transcript_through(
    archive: &Archive,
    agent: Agent,
    session: &Session,
    scrub: impl Fn(&str) -> String,
) -> laravel::Result<Vec<Entry>> {
    let Some(native) = Native::of(agent) else {
        return Ok(Vec::new());
    };
    let shapes = Redactor::shapes();

    Ok(transcript_end(archive, native, session)
        .await?
        .iter()
        .flat_map(|record| native.entries(&shapes, &scrub(record)))
        .collect())
}

/// Up to `limit` bytes of the file `member` in an archive, from the offset `from`, with the file's
/// size; `None` when the archive has no such file. From an offset past 0 the read starts one byte
/// early, as a Box's read does (`sessions::read`): whether that byte ends a line says whether the
/// read starts on a record. So a page goes through a transcript of any size, a part at a time.
pub async fn member_range(
    archive: &Archive,
    member: &str,
    from: u64,
    limit: u64,
) -> laravel::Result<Option<(u64, Vec<u8>)>> {
    if let Some(store) = session_store::open(archive).await?
        && let Some(size) = store.size(member)
    {
        let from = from.min(size);
        let start = from.saturating_sub(1);
        if let Some(read) = store.range(member, start, limit + (from - start)).await? {
            return Ok(Some((size, read)));
        }
    }
    let wanted = member.to_owned();
    read_tar(&archive.path(), move |tar| {
        for entry in tar.entries()? {
            let mut entry = entry?;
            if entry.path()?.to_string_lossy() != wanted {
                continue;
            }
            let size = entry.header().size()?;
            let from = from.min(size);
            let start = from.saturating_sub(1);
            io::copy(&mut (&mut entry).take(start), &mut io::sink())?;
            let mut read = Vec::new();
            (&mut entry).take(limit + (from - start)).read_to_end(&mut read)?;
            return Ok(Some((size, read)));
        }
        Ok(None)
    })
    .await
}

/// Copies the file `member` of an archive to `to`, and says whether the archive had it.
pub async fn extract_member(archive: &Archive, member: &str, to: std::path::PathBuf) -> laravel::Result<bool> {
    if let Some(store) = session_store::open(archive).await?
        && store.copy(member, &to).await?
    {
        return Ok(true);
    }
    let wanted = member.to_owned();
    read_tar(&archive.path(), move |tar| {
        for entry in tar.entries()? {
            let mut entry = entry?;
            if entry.path()?.to_string_lossy() != wanted {
                continue;
            }
            let mut file = std::fs::File::create(&to)?;
            io::copy(&mut entry, &mut file)?;
            return Ok(true);
        }
        Ok(false)
    })
    .await
}

/// The records of a transcript's end in an archive, as they are: the lines of its last
/// `TRANSCRIPT_LIMIT` bytes, or agy's last steps whose blobs take that much, each as the line a
/// Box prints for it (`agy::DUMP`).
async fn transcript_end(archive: &Archive, native: &Native, session: &Session) -> laravel::Result<Vec<String>> {
    let wanted = format!("{}{}", native.root, session.path);
    if matches!(native.store, Store::Steps) {
        let scratch = Scratch::new(&format!("transcript-{}", archive.id))?;
        let copy = scratch.path("agy.db");
        let steps = match extract_member(archive, &wanted, copy.clone()).await? {
            true => agy::read(&copy).await?,
            false => Vec::new(),
        };
        drop(scratch);
        let mut taken = 0;
        let mut end: Vec<String> = steps
            .iter()
            .rev()
            .take_while(|step| {
                taken += (step.payload.len() + step.error.len()) as u64;
                taken <= TRANSCRIPT_LIMIT
            })
            .map(agy::Step::line)
            .collect();
        end.reverse();
        return Ok(end);
    }
    if let Some(store) = session_store::open(archive).await?
        && let Some(size) = store.size(&wanted)
        && let Some(end) = store
            .range(&wanted, size.saturating_sub(TRANSCRIPT_LIMIT), TRANSCRIPT_LIMIT)
            .await?
    {
        return Ok(String::from_utf8_lossy(&end).lines().map(str::to_owned).collect());
    }
    let bytes = read_tar(&archive.path(), move |tar| {
        for entry in tar.entries()? {
            let mut entry = entry?;
            if entry.path()?.to_string_lossy() != wanted {
                continue;
            }
            let size = entry.header().size()?;
            let skip = size.saturating_sub(TRANSCRIPT_LIMIT);
            io::copy(&mut (&mut entry).take(skip), &mut io::sink())?;
            let mut end = Vec::new();
            entry.read_to_end(&mut end)?;
            return Ok(end);
        }
        Ok(Vec::new())
    })
    .await?;

    Ok(String::from_utf8_lossy(&bytes).lines().map(str::to_owned).collect())
}

/// Removes the archives whose keep time is over, file, record and index, when an operator set a
/// keep time (`KITCHEN_ARCHIVE_DAYS`). Without one, the default since #436, nothing is ever
/// removed. The keep time counts from the Box's delete: a row whose Box was not deleted (a
/// running Box's capture, or what an unfinished delete kept) is never expired.
pub async fn expire() -> laravel::Result<u64> {
    let Some(days) = keep_days() else {
        return Ok(0);
    };
    let before = Timestamp::from(laravel::now()) - (days * 24).hours();
    let expired = Archive::query()
        .filter(Archive::deleted_at.is_not_null() & Archive::deleted_at.lt(before))
        .get()
        .await?;

    let mut removed = 0;
    for archive in expired {
        storage::delete(&archive.path()).await?;
        given_secrets::forget_archive(archive.id).await?;
        index::forget(archive.id).await?;
        if let Some(box_id) = archive.box_id {
            box_usage::forget(box_id).await?;
        }
        archive.delete().await?;
        removed += 1;
    }

    // A file without a record: a delete was stopped between storing the file and recording it.
    let recorded: Vec<String> = Archive::query().pluck(Archive::file).await?;
    let mut files = storage::all_files("archives")?;
    while let Some(path) = files.next().await {
        let path = path?;
        let name = path.rsplit('/').next().unwrap_or_default();
        let modified = storage::last_modified(&path)
            .await?
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(i64::MAX, |since| i64::try_from(since.as_secs()).unwrap_or(i64::MAX));
        if recorded.iter().any(|file| file == name) || modified >= before.as_second() {
            continue;
        }
        storage::delete(&path).await?;
        removed += 1;
    }
    session_store::sweep().await?;

    Ok(removed)
}

/// `KITCHEN_ARCHIVE_DAYS`, kept between a day and a hundred years, or `None` to keep every
/// archive for good: unset or 0, the default.
pub fn keep_days() -> Option<i64> {
    let days = laravel::config().section::<Archives>().keep_days?;
    (days > 0).then(|| i64::try_from(days).unwrap_or(i64::MAX).clamp(1, 36_500))
}

/// A directory for one job's working files, beside `archives/` on the storage disk when that is
/// a local disk, else in the Kitchen's `storage/app`. Never the temp directory, which can be
/// memory: these files are as big as a Box's sessions. It goes when the guard is dropped, on
/// every path out; one that a crash left is removed by [`sweep_scratch`].
pub struct Scratch(std::path::PathBuf);

impl Scratch {
    pub fn new(name: &str) -> io::Result<Self> {
        let directory = scratch_root().join(format!(
            "{name}-{}-{}",
            std::process::id(),
            Timestamp::from(laravel::now()).as_nanosecond()
        ));
        std::fs::create_dir_all(&directory)?;

        Ok(Self(directory))
    }

    pub fn dir(&self) -> &std::path::Path {
        &self.0
    }

    pub fn path(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// How old a scratch directory must be before [`sweep_scratch`] takes it: longer than any job
/// that makes one runs.
pub const SCRATCH_LEFT_AFTER: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Removes what a crash left in the scratch directory: every entry older than
/// [`SCRATCH_LEFT_AFTER`]. The capture and the index call it as they start. A failure is only
/// logged.
pub fn sweep_scratch() {
    let Ok(entries) = std::fs::read_dir(scratch_root()) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age >= SCRATCH_LEFT_AFTER);
        if !old {
            continue;
        }
        let path = entry.path();
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
            _ => std::fs::remove_file(&path),
        };
        if let Err(error) = removed {
            tracing::warn!(path = %path.display(), %error, "a scratch entry a crash left could not be removed");
        }
    }
}

/// Where [`Scratch`] directories are.
pub fn scratch_root() -> std::path::PathBuf {
    let config = laravel::config();
    let filesystems = config.section::<Filesystems>();
    let root = match filesystems.disks.get(&filesystems.default) {
        Some(DiskConfig::Local(disk)) => config.app.base_path.join(&disk.root),
        _ => config.app.storage_path("app"),
    };

    root.join("scratch")
}

/// Runs `read` on the decompressed tar at `path` in the Kitchen's storage, off the async threads.
pub async fn read_tar<T, F>(path: &str, read: F) -> laravel::Result<T>
where
    T: Send + 'static,
    F: FnOnce(&mut tar::Archive<zstd::Decoder<'static, io::BufReader<StorageReader>>>) -> io::Result<T>
        + Send
        + 'static,
{
    let reader = StorageReader::open(path).await?;
    let read = laravel::task::spawn_blocking(move || {
        let mut tar = tar::Archive::new(zstd::Decoder::new(reader)?);
        read(&mut tar)
    })
    .await
    .map_err(|error| laravel::Error::msg(error.to_string()))?;

    Ok(read?)
}

/// The storage failed while a file was read: an error of reading, not of the bytes read.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StorageFailed(pub String);

/// A file in the Kitchen's storage as a blocking reader, for a blocking thread.
pub struct StorageReader {
    stream: ByteStream,
    handle: Handle,
    chunk: Bytes,
}

impl StorageReader {
    /// The file at `path`, read on a blocking thread of this runtime.
    pub async fn open(path: &str) -> laravel::Result<Self> {
        Ok(Self {
            stream: storage::read_stream(path).await?.stream,
            handle: Handle::current(),
            chunk: Bytes::new(),
        })
    }
}

impl Read for StorageReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.chunk.is_empty() {
            match self.handle.block_on(self.stream.next()) {
                None => return Ok(0),
                Some(Ok(chunk)) => self.chunk = chunk,
                Some(Err(error)) => return Err(io::Error::other(StorageFailed(error.to_string()))),
            }
        }
        let count = buffer.len().min(self.chunk.len());
        buffer[..count].copy_from_slice(&self.chunk[..count]);
        self.chunk = self.chunk.slice(count..);

        Ok(count)
    }
}
