//! The Box scripts of this release (`images/box/` in the repository), built into the binary.

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

include!(concat!(env!("OUT_DIR"), "/box_files.rs"));

/// The tar a Launch sends to a Box: `box/...`, and the repository's `kitchen-setup.toml` beside
/// it when the repository has one (`images/box/README.md`, "Send the files").
pub fn archive(kitchen_setup: Option<&str>) -> io::Result<Vec<u8>> {
    // The files are dated now: GNU tar warns about a time stamp of 0.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let mut tar = tar::Builder::new(Vec::new());
    for (path, executable, bytes) in BOX_FILES {
        append(&mut tar, path, if *executable { 0o755 } else { 0o644 }, now, bytes)?;
    }
    if let Some(text) = kitchen_setup {
        append(&mut tar, "kitchen-setup.toml", 0o644, now, text.as_bytes())?;
    }

    tar.into_inner()
}

fn append(tar: &mut tar::Builder<Vec<u8>>, path: &str, mode: u32, mtime: u64, bytes: &[u8]) -> io::Result<()> {
    let mut header = tar::Header::new_ustar();
    header.set_size(bytes.len() as u64);
    header.set_mode(mode);
    header.set_mtime(mtime);
    header.set_cksum();

    tar.append_data(&mut header, path, bytes)
}
