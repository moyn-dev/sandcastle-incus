//! The session store (#519, ADR-0005): every session file of an archive or a capture, cut into
//! parts of `PART_BYTES` compressed one by one, beside the tar. A page of a transcript reads the
//! one or two parts it needs instead of decompressing the tar from its start, so the last page of
//! the largest session costs what the first does. The tar stays as it was and is still what a
//! download gives.
//!
//! The store is named by the tar's sha256 (`session-store/<sha256>/`), so what it holds is the
//! tar's, whatever row points at it. The index writes it (`write`, from
//! `index::archive_sessions`) and its manifest last, so a store without a manifest is never read.
//! A reader without a store reads the tar (`archives::member_range` and the others), so nothing
//! waits for the store. `sweep` removes a store no row's tar has: a capture's older snapshot, an
//! archive that expired.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::Path;

use laravel::storage::{self, NotFound};
use laravel::stream::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;

use super::agent_sessions::native::Native;
use super::agent_sessions::t3;
use super::archives;
use crate::models::Archive;

/// How much of a session one part holds, before compression: twice a page (`sessions::READ_BYTES`),
/// so a page reads at most two parts.
pub const PART_BYTES: u64 = 1 << 20;

const ROOT: &str = "session-store";
/// Parts take 15% less than at the tar's level 3 and decompress as fast; only the index's
/// write takes longer (ADR-0005).
const LEVEL: i32 = 9;

/// An archive's store: which of its files it holds, by their paths in the tar.
pub struct Store {
    root: String,
    members: BTreeMap<String, Member>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    members: BTreeMap<String, Member>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Member {
    /// The directory of its parts, a number: a path in the tar is no name on every disk.
    dir: usize,
    size: u64,
}

/// Whether a file of the tar goes into the store: a file a session page reads.
pub fn holds(path: &str) -> bool {
    Native::at(path).is_some() || t3::is_database(path)
}

/// The archive's store, or `None` while there is none: not written yet, or its writing stopped.
pub async fn open(archive: &Archive) -> laravel::Result<Option<Store>> {
    let Some(root) = root_of(&archive.tar_sha256) else {
        return Ok(None);
    };
    match storage::json::<Manifest>(&manifest_of(&root)).await {
        Ok(manifest) => Ok(Some(Store {
            root,
            members: manifest.members,
        })),
        Err(error) if error.is::<NotFound>() => Ok(None),
        Err(error) => Err(error),
    }
}

impl Store {
    /// The size of the file `member`, `None` when the store does not hold it.
    pub fn size(&self, member: &str) -> Option<u64> {
        self.members.get(member).map(|found| found.size)
    }

    /// The bytes of `member` from `start`, at most `limit`; `None` when the store does not hold it.
    pub async fn range(&self, member: &str, start: u64, limit: u64) -> laravel::Result<Option<Vec<u8>>> {
        let Some(found) = self.members.get(member).copied() else {
            return Ok(None);
        };
        let start = start.min(found.size);
        let end = start.saturating_add(limit).min(found.size);
        let mut read = Vec::with_capacity((end - start) as usize);
        let mut part = start / PART_BYTES;
        while part * PART_BYTES < end {
            let Some(bytes) = self.part(found, part).await else {
                return Ok(None);
            };
            let at = part * PART_BYTES;
            let from = (start.max(at) - at) as usize;
            let to = ((end - at) as usize).min(bytes.len());
            read.extend_from_slice(&bytes[from.min(to)..to]);
            part += 1;
        }

        Ok(Some(read))
    }

    /// Writes the whole file `member` to `to`, and says whether the store holds it.
    pub async fn copy(&self, member: &str, to: &Path) -> laravel::Result<bool> {
        let Some(found) = self.members.get(member).copied() else {
            return Ok(false);
        };
        let mut file = std::fs::File::create(to)?;
        for part in 0..found.size.div_ceil(PART_BYTES) {
            let Some(bytes) = self.part(found, part).await else {
                return Ok(false);
            };
            file.write_all(&bytes)?;
        }

        Ok(true)
    }

    /// One part, or `None` when it cannot be read: the caller then reads the tar, so a store a
    /// sweep cut into (`sweep`) is slow, never wrong or a failure.
    async fn part(&self, member: Member, part: u64) -> Option<Vec<u8>> {
        let path = part_of(&self.root, member.dir, part);
        let read = match storage::get_with_limit(&path, 2 * PART_BYTES).await {
            Ok(compressed) => zstd::bulk::decompress(&compressed, PART_BYTES as usize).map_err(laravel::Error::from),
            Err(error) => Err(error),
        };
        read.inspect_err(|error| tracing::warn!(part = %path, %error, "session store part unreadable, reading the tar"))
            .ok()
    }
}

/// Writes the archive's store from its tar, unless it is there. Safe to repeat: a store that a
/// crash left without its manifest is written again over itself.
pub async fn write(archive: &Archive) -> laravel::Result<()> {
    let Some(root) = root_of(&archive.tar_sha256) else {
        return Ok(());
    };
    if storage::exists(&manifest_of(&root)).await? {
        return Ok(());
    }
    let handle = Handle::current();
    let parts_root = root.clone();
    let members = archives::read_tar(&archive.path(), move |tar| {
        let mut members = BTreeMap::new();
        for entry in tar.entries()? {
            let mut entry = entry?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path()?.to_string_lossy().into_owned();
            // A tar read from its start finds a path's first file; so does the store.
            if !holds(&path) || members.contains_key(&path) {
                continue;
            }
            let dir = members.len();
            let size = write_parts(&mut entry, |part, bytes| {
                handle
                    .block_on(storage::put(&part_of(&parts_root, dir, part), bytes))
                    .map_err(io::Error::other)
            })?;
            members.insert(path, Member { dir, size });
        }
        Ok(members)
    })
    .await?;
    storage::put(&manifest_of(&root), serde_json::to_vec(&Manifest { members })?).await?;

    Ok(())
}

/// Cuts `file` into parts, compresses each and hands it to `put`; answers the file's size.
fn write_parts(file: &mut impl Read, mut put: impl FnMut(u64, Vec<u8>) -> io::Result<()>) -> io::Result<u64> {
    let mut buffer = vec![0; PART_BYTES as usize];
    let mut size = 0;
    for part in 0.. {
        let mut filled = 0;
        while filled < buffer.len() {
            match file.read(&mut buffer[filled..])? {
                0 => break,
                read => filled += read,
            }
        }
        if filled == 0 && part > 0 {
            break;
        }
        put(part, zstd::bulk::compress(&buffer[..filled], LEVEL)?)?;
        size += filled as u64;
        if filled < buffer.len() {
            break;
        }
    }

    Ok(size)
}

/// Removes every store whose tar no archive or capture has any more: a capture's older snapshot,
/// a delete's tar that replaced a capture, an archive that expired. Answers how many it removed.
pub async fn sweep() -> laravel::Result<u64> {
    let kept: std::collections::HashSet<String> =
        Archive::query().pluck(Archive::tar_sha256).await?.into_iter().collect();
    let mut removed = 0;
    let mut directories = storage::directories(ROOT)?;
    while let Some(directory) = directories.next().await {
        let directory = directory?;
        let name = directory.rsplit('/').next().unwrap_or_default();
        // A store whose tar came after `kept` was read may be being written now.
        if kept.contains(name) || Archive::query().filter(Archive::tar_sha256.eq(name)).exists().await? {
            continue;
        }
        storage::delete_directory(&directory).await?;
        removed += 1;
    }

    Ok(removed)
}

/// Where the store of the tar with this sha256 is; `None` for a value that is no sha256.
fn root_of(tar_sha256: &str) -> Option<String> {
    let is_sha256 = tar_sha256.len() == 64 && tar_sha256.bytes().all(|byte| byte.is_ascii_hexdigit());

    is_sha256.then(|| format!("{ROOT}/{}", tar_sha256.to_ascii_lowercase()))
}

fn manifest_of(root: &str) -> String {
    format!("{root}/manifest.json")
}

fn part_of(root: &str, dir: usize, part: u64) -> String {
    format!("{root}/{dir}/{part}.zst")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_cut_into_whole_parts_and_an_empty_file_is_one_empty_part() {
        let cut = |size: usize| {
            let data: Vec<u8> = (0..size).map(|n| (n % 251) as u8).collect();
            let mut parts = Vec::new();
            let written = write_parts(&mut &data[..], |part, bytes| {
                parts.push((part, zstd::bulk::decompress(&bytes, PART_BYTES as usize).unwrap()));
                Ok(())
            })
            .unwrap();
            let joined: Vec<u8> = parts.iter().flat_map(|(_, bytes)| bytes.clone()).collect();
            assert_eq!((written as usize, joined), (size, data));
            parts.iter().map(|(part, _)| *part).collect::<Vec<_>>()
        };

        assert_eq!(cut(0), vec![0]);
        assert_eq!(cut(10), vec![0]);
        assert_eq!(cut(PART_BYTES as usize), vec![0]);
        assert_eq!(cut(PART_BYTES as usize + 1), vec![0, 1]);
        assert_eq!(cut(3 * PART_BYTES as usize - 5), vec![0, 1, 2]);
    }

    #[test]
    fn only_a_sha256_names_a_store() {
        assert_eq!(
            root_of(&"ab".repeat(32)),
            Some(format!("session-store/{}", "ab".repeat(32)))
        );
        assert_eq!(root_of("../../etc"), None);
        assert_eq!(root_of(""), None);
    }
}
