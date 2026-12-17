//! A capture only grows (#436). The Box removes session files by itself (Claude Code's
//! `cleanupPeriodDays`, a thread deleted in T3), and its next snapshot lacks them. Before such a
//! snapshot replaces the stored one, [`grow`] adds what the stored one had and the new one lacks,
//! so no session the Kitchen once kept is lost. T3 keeps all threads in one database, which is in
//! both: when threads went from it, the stored copy is kept beside the new one under
//! [`KEPT`]`<UTC time>/`, and the index and the session page read a thread from there.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use laravel::storage::{self, Bytes};
use laravel::stream::stream;
use laravel::time::Timestamp;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::actions::agent_sessions::t3;
use crate::actions::archives::{self, StorageFailed, StorageReader};
use crate::actions::box_tar::{self, Tar};
use crate::models::Archive;

/// Where a capture keeps copies of T3's database that threads went from.
pub const KEPT: &str = ".kitchen-kept/";

const LEVEL: i32 = 3;

/// What [`grow`] added to the new snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grown {
    /// The tar as it is stored now.
    pub tar: Tar,
    /// Files of the stored snapshot the new one lacked.
    pub files: usize,
    /// Whether the stored T3 database was kept beside the new one.
    pub t3: bool,
}

/// The stored snapshot a newer one was to grow from could not be read. Its file is left as it is.
#[derive(Debug, thiserror::Error)]
#[error("the stored snapshot could not be read: {0}")]
pub struct Unreadable(pub String);

/// The merged tar did not decompress to the tar that was written.
#[derive(Debug, thiserror::Error)]
#[error("the merged snapshot does not decompress to the tar that was written")]
pub struct NotVerified;

/// Adds to the new snapshot at `partial` (a compressed tar in the Kitchen's storage) what the
/// stored snapshot of `previous` has and it lacks, and writes it back to `partial`, verified as
/// the delete verifies what it fetched. `None` when it lacks nothing: `partial` is left as the
/// Box sent it. A stored snapshot that cannot be read is [`Unreadable`], and the file of
/// `previous` is never written.
pub async fn grow(previous: &Archive, partial: &str) -> laravel::Result<Option<Grown>> {
    let scratch = Scratch::new(previous.id)?;
    let result = grow_with(previous, partial, &scratch).await;
    scratch.remove();

    result
}

async fn grow_with(previous: &Archive, partial: &str, scratch: &Scratch) -> laravel::Result<Option<Grown>> {
    let old_database = scratch.path("old.sqlite");
    let new_database = scratch.path("new.sqlite");
    let old = scan(&previous.path(), old_database.clone()).await?;
    let new = scan(partial, new_database.clone()).await?;
    let missing: BTreeSet<String> = old.difference(&new).cloned().collect();
    let database = t3::DATABASE.to_owned();
    let keep_t3 =
        old.contains(&database) && new.contains(&database) && threads_went(&old_database, &new_database).await;
    if missing.is_empty() && !keep_t3 {
        return Ok(None);
    }

    let merged = scratch.path("merged.tar.zst");
    let kept_t3 = keep_t3.then(|| {
        (
            old_database,
            format!(
                "{KEPT}{}/{}",
                Timestamp::from(laravel::now()).strftime("%Y%m%dT%H%M%S%.3fZ"),
                t3::DATABASE
            ),
        )
    });
    let new_reader = StorageReader::open(partial).await?;
    let old_reader = StorageReader::open(&previous.path()).await?;
    let files = missing.len();
    let to = merged.clone();
    let tar = laravel::task::spawn_blocking(move || write_merged(new_reader, old_reader, &missing, kept_t3, &to))
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??;
    upload(&merged, partial).await?;
    if box_tar::verify(partial).await? != tar {
        return Err(NotVerified.into());
    }

    Ok(Some(Grown {
        tar,
        files,
        t3: keep_t3,
    }))
}

/// The files of a stored snapshot, with T3's database copied to `database` when it has one. A
/// file that is not there, or does not decompress or parse, is [`Unreadable`]. The storage
/// failing as it reads, or the scratch file failing as it is written, is an ordinary error: the
/// file may read well the next time.
async fn scan(path: &str, database: PathBuf) -> laravel::Result<BTreeSet<String>> {
    let reader = match StorageReader::open(path).await {
        Ok(reader) => reader,
        Err(error) if !storage::exists(path).await? => return Err(Unreadable(error.to_string()).into()),
        Err(error) => return Err(error),
    };
    let copy = std::fs::File::create(&database)?;
    let scanned = laravel::task::spawn_blocking(move || paths_in(reader, copy))
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;

    scanned.map_err(|error| match unreadable(&error) {
        true => Unreadable(error.to_string()).into(),
        false => error.into(),
    })
}

/// The paths in a compressed tar, with T3's database written to `database`.
fn paths_in(reader: impl io::Read, database: std::fs::File) -> io::Result<BTreeSet<String>> {
    let mut tar = tar::Archive::new(zstd::Decoder::new(reader)?);
    let mut database = Scratched(database);
    let mut paths = BTreeSet::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().into_owned();
        if path == t3::DATABASE {
            io::copy(&mut entry, &mut database)?;
        }
        paths.insert(path);
    }

    Ok(paths)
}

/// Whether reading a stored file failed on its bytes, not on the storage or the scratch disk.
fn unreadable(error: &io::Error) -> bool {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = error.get_ref().map(|inner| inner as _);
    while let Some(error) = cause {
        if error.is::<StorageFailed>() || error.is::<ScratchFailed>() {
            return false;
        }
        cause = match error.downcast_ref::<io::Error>() {
            Some(io) => io.get_ref().map(|inner| inner as _),
            None => error.source(),
        };
    }

    true
}

/// Writing a scratch file failed.
#[derive(Debug, thiserror::Error)]
#[error("a scratch file could not be written: {0}")]
struct ScratchFailed(io::Error);

/// A scratch file whose write errors say so.
struct Scratched(std::fs::File);

impl Write for Scratched {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0
            .write(data)
            .map_err(|error| io::Error::other(ScratchFailed(error)))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush().map_err(|error| io::Error::other(ScratchFailed(error)))
    }
}

/// Whether a thread of the old database is not in the new one. A database that cannot be read is
/// not kept again: it would be kept on every capture.
async fn threads_went(old: &Path, new: &Path) -> bool {
    let Ok(old) = t3::thread_ids(old).await else {
        return false;
    };
    let new = t3::thread_ids(new).await.unwrap_or_default();

    old.difference(&new).next().is_some()
}

/// The new snapshot's files, then the old one's in `missing`, then the kept T3 database, as one
/// compressed tar at `to`. Answers the tar's sha256 and size.
fn write_merged(
    new: StorageReader,
    old: StorageReader,
    missing: &BTreeSet<String>,
    kept_t3: Option<(PathBuf, String)>,
    to: &Path,
) -> io::Result<Tar> {
    let encoder = zstd::stream::write::Encoder::new(std::fs::File::create(to)?, LEVEL)?;
    let mut builder = tar::Builder::new(Hashed {
        inner: encoder,
        hasher: Sha256::new(),
        bytes: 0,
    });
    builder.mode(tar::HeaderMode::Complete);

    let mut copy = |reader: StorageReader, wanted: &dyn Fn(&str) -> bool| -> io::Result<()> {
        let mut tar = tar::Archive::new(zstd::Decoder::new(reader)?);
        for entry in tar.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.to_string_lossy().into_owned();
            if wanted(&path) {
                let mut header = entry.header().clone();
                builder.append_data(&mut header, &path, &mut entry)?;
            }
        }
        Ok(())
    };
    copy(new, &|_| true)?;
    copy(old, &|path| missing.contains(path))?;
    if let Some((database, path)) = kept_t3 {
        let mut file = std::fs::File::open(&database)?;
        let mut header = tar::Header::new_gnu();
        header.set_size(file.metadata()?.len());
        header.set_mode(0o644);
        header.set_mtime(Timestamp::from(laravel::now()).as_second().max(0) as u64);
        builder.append_data(&mut header, &path, &mut file)?;
    }

    let hashed = builder.into_inner()?;
    hashed.inner.finish()?.flush()?;

    Ok(Tar {
        sha256: hashed
            .hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        bytes: hashed.bytes,
    })
}

/// The merged file into the Kitchen's storage at `partial`, in place of the Box's.
async fn upload(merged: &Path, partial: &str) -> laravel::Result<()> {
    let mut file = tokio::fs::File::open(merged).await?;
    let body = stream! {
        loop {
            let mut buffer = vec![0; 1 << 20];
            match file.read(&mut buffer).await {
                Ok(0) => break,
                Ok(read) => {
                    buffer.truncate(read);
                    yield Ok::<Bytes, io::Error>(Bytes::from(buffer));
                }
                Err(error) => {
                    yield Err(error);
                    break;
                }
            }
        }
    };
    storage::write_stream(partial, body).await?;

    Ok(())
}

/// Passes the tar to the compressor and counts what passes.
struct Hashed<W: Write> {
    inner: W,
    hasher: Sha256,
    bytes: u64,
}

impl<W: Write> Write for Hashed<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(data)?;
        self.hasher.update(&data[..written]);
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// A directory of the storage disk's for one merge, removed after it.
struct Scratch(PathBuf);

impl Scratch {
    fn new(archive: u64) -> io::Result<Self> {
        Ok(Self(archives::scratch_dir(&format!("merge-{archive}"))?))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn remove(self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compressed_tar() -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, data) in [("a.jsonl", vec![b'x'; 300_000]), (t3::DATABASE, vec![b'y'; 300_000])] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, path, &data[..]).unwrap();
        }
        zstd::encode_all(&tar.into_inner().unwrap()[..], 3).unwrap()
    }

    /// A file to write T3's database to, unlinked at once: these tests never read it.
    fn scratch_file() -> std::fs::File {
        let path = std::env::temp_dir().join(format!(
            "kitchen-scan-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let file = std::fs::File::create(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        file
    }

    /// The storage fails after `good` bytes.
    struct Failing {
        bytes: Vec<u8>,
        at: usize,
        good: usize,
    }

    impl io::Read for Failing {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.at >= self.good {
                return Err(io::Error::other(StorageFailed("the disk went away".into())));
            }
            let count = buffer.len().min(self.good - self.at).min(self.bytes.len() - self.at);
            buffer[..count].copy_from_slice(&self.bytes[self.at..self.at + count]);
            self.at += count;
            Ok(count)
        }
    }

    #[test]
    fn bytes_that_are_no_compressed_tar_are_unreadable() {
        let error = paths_in(&b"not a zst"[..], scratch_file()).unwrap_err();
        assert!(unreadable(&error), "{error}");

        let mut cut = compressed_tar();
        cut.truncate(cut.len() / 2);
        let error = paths_in(&cut[..], scratch_file()).unwrap_err();
        assert!(unreadable(&error), "{error}");
    }

    #[test]
    fn a_storage_that_fails_as_it_reads_is_no_unreadable_file() {
        let bytes = compressed_tar();
        for good in [0, 10, bytes.len() / 2] {
            let reader = Failing {
                bytes: bytes.clone(),
                at: 0,
                good,
            };
            let error = paths_in(reader, scratch_file()).unwrap_err();
            assert!(!unreadable(&error), "{good}: {error}");
        }
    }

    #[test]
    fn a_scratch_file_that_cannot_be_written_is_no_unreadable_file() {
        let read_only = std::fs::File::open("/dev/null").unwrap();

        let error = paths_in(&compressed_tar()[..], read_only).unwrap_err();

        assert!(!unreadable(&error), "{error}");
    }

    #[test]
    fn a_whole_tar_is_read() {
        let paths = paths_in(&compressed_tar()[..], scratch_file()).unwrap();
        assert_eq!(paths.len(), 2);
    }
}
