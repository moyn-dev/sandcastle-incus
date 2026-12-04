//! Reading and expiring the archives of deleted Boxes. An archive is a `.tar.zst` in the
//! Kitchen's storage, read through the framework's filesystem and decompressed here, so the
//! Kitchen's machine needs neither `tar` nor `zstd`.

use std::io::{self, Read};

use laravel::model::create;
use laravel::prelude::*;
use laravel::storage::{self, ByteStream, Bytes};
use laravel::stream::StreamExt;
use laravel::time::Timestamp;
use tokio::runtime::Handle;

use crate::actions::transcript::{self, Entry, Session};
use crate::config::archives::Archives;
use crate::models::{Archive, BoxRecord};

/// Where Claude Code's transcripts are in an archive.
const PROJECTS: &str = ".claude/projects/";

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

/// A deleted Box's archive by its id. One whose Box is not deleted yet is not found.
pub async fn find(id: u64) -> laravel::Result<Option<Archive>> {
    Archive::first_where(Archive::id.eq(id) & Archive::deleted_at.is_not_null()).await
}

/// The record of an archive the Kitchen has verified, a copy of its Box's record. Its Box is not
/// deleted yet; `deleted_at` stays unset until it is.
pub async fn record(
    record: &BoxRecord,
    file: &str,
    bytes: u64,
    tar_sha256: &str,
    tar_bytes: u64,
) -> laravel::Result<Archive> {
    if let Some(mut archive) = Archive::first_where(Archive::file.eq(file)).await? {
        laravel::model::update!(archive {
            bytes: bytes,
            tar_sha256: tar_sha256,
            tar_bytes: tar_bytes,
        })
        .await?;
        return Ok(archive);
    }

    create!(Archive {
        file: file,
        machine: &record.machine,
        user_id: record.user_id,
        owner: &record.owner,
        repo: &record.repo,
        kind: &record.kind,
        number: record.number,
        branch: &record.branch,
        title: &record.title,
        launched_at: record.launched_at,
        bytes: bytes,
        tar_sha256: tar_sha256,
        tar_bytes: tar_bytes,
    })
    .await
}

/// The Claude Code sessions in an archive.
pub async fn sessions(archive: &Archive) -> laravel::Result<Vec<Session>> {
    read_tar(&archive.path(), |tar| {
        let mut found = Vec::new();
        for entry in tar.entries()? {
            let entry = entry?;
            let header = entry.header();
            if !header.entry_type().is_file() {
                continue;
            }
            let path = entry.path()?.to_string_lossy().into_owned();
            if let Some(under) = path.strip_prefix(PROJECTS)
                && let Some(session) = Session::at(under, header.size()?, header.mtime()?)
            {
                found.push(session);
            }
        }
        Ok(found)
    })
    .await
}

/// The end of one transcript in an archive, at most `TRANSCRIPT_LIMIT` bytes, as entries.
pub async fn transcript(archive: &Archive, session: &Session) -> laravel::Result<Vec<Entry>> {
    let wanted = format!("{PROJECTS}{}", session.path);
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

    Ok(transcript::read(&bytes))
}

/// Removes the archives whose keep time is over, file and record. An archive whose Box was never
/// deleted counts from when it was made.
pub async fn expire() -> laravel::Result<u64> {
    let days = laravel::config().section::<Archives>().keep_days;
    let before = Timestamp::from(laravel::now()) - i64::try_from(days.saturating_mul(24)).unwrap_or(i64::MAX).hours();
    let expired = Archive::query()
        .filter(Archive::deleted_at.lt(before) | (Archive::deleted_at.is_null() & Archive::created_at.lt(before)))
        .get()
        .await?;

    let mut removed = 0;
    for archive in expired {
        storage::delete(&archive.path()).await?;
        archive.delete().await?;
        removed += 1;
    }

    Ok(removed)
}

/// Runs `read` on the decompressed tar at `path` in the Kitchen's storage, off the async threads.
async fn read_tar<T, F>(path: &str, read: F) -> laravel::Result<T>
where
    T: Send + 'static,
    F: FnOnce(&mut tar::Archive<zstd::Decoder<'static, io::BufReader<StorageReader>>>) -> io::Result<T>
        + Send
        + 'static,
{
    let file = storage::read_stream(path).await?;
    let reader = StorageReader {
        stream: file.stream,
        handle: Handle::current(),
        chunk: Bytes::new(),
    };
    let read = laravel::task::spawn_blocking(move || {
        let mut tar = tar::Archive::new(zstd::Decoder::new(reader)?);
        read(&mut tar)
    })
    .await
    .map_err(|error| laravel::Error::msg(error.to_string()))?;

    Ok(read?)
}

/// A file in the Kitchen's storage as a blocking reader, for a blocking thread.
pub struct StorageReader {
    stream: ByteStream,
    handle: Handle,
    chunk: Bytes,
}

impl Read for StorageReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.chunk.is_empty() {
            match self.handle.block_on(self.stream.next()) {
                None => return Ok(0),
                Some(Ok(chunk)) => self.chunk = chunk,
                Some(Err(error)) => return Err(io::Error::other(error.to_string())),
            }
        }
        let count = buffer.len().min(self.chunk.len());
        buffer[..count].copy_from_slice(&self.chunk[..count]);
        self.chunk = self.chunk.slice(count..);

        Ok(count)
    }
}
