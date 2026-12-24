//! The Box scripts of this release (`images/box/` in the repository), built into the binary.

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use super::FirstThread;

include!(concat!(env!("OUT_DIR"), "/box_files.rs"));

/// The tar a Launch sends to a Box: `box/...`, `latest.tsv` (the newest release of each tool,
/// `box_changes::latest`), the repository's `kitchen-setup.toml` beside them when the repository
/// has one, and `thread/` when the launcher gave a first thread (`images/box/README.md`, "Send the
/// files").
pub fn archive(kitchen_setup: Option<&str>, thread: Option<&FirstThread>, latest: &str) -> io::Result<Vec<u8>> {
    // The files are dated now: GNU tar warns about a time stamp of 0.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let mut tar = tar::Builder::new(Vec::new());
    for (path, executable, bytes) in BOX_FILES {
        append(&mut tar, path, if *executable { 0o755 } else { 0o644 }, now, bytes)?;
    }
    append(&mut tar, "latest.tsv", 0o644, now, latest.as_bytes())?;
    if let Some(text) = kitchen_setup {
        append(&mut tar, "kitchen-setup.toml", 0o644, now, text.as_bytes())?;
    }
    for (path, text) in thread.map(FirstThread::files).unwrap_or_default() {
        append(&mut tar, path, 0o644, now, text.as_bytes())?;
    }

    tar.into_inner()
}

/// Every Box file a Launch sends, by its path in the tar (`box/...`), with its bytes.
pub fn box_files() -> impl Iterator<Item = (&'static str, &'static [u8])> {
    BOX_FILES.iter().map(|(path, _, bytes)| (*path, *bytes))
}

/// The text of one of the Box's files, by its path in the tar.
pub fn box_file(path: &str) -> Option<&'static str> {
    let (_, _, bytes) = BOX_FILES.iter().find(|(name, _, _)| *name == path)?;
    std::str::from_utf8(bytes).ok()
}

fn append(tar: &mut tar::Builder<Vec<u8>>, path: &str, mode: u32, mtime: u64, bytes: &[u8]) -> io::Result<()> {
    let mut header = tar::Header::new_ustar();
    header.set_size(bytes.len() as u64);
    header.set_mode(mode);
    header.set_mtime(mtime);
    header.set_cksum();

    tar.append_data(&mut header, path, bytes)
}
