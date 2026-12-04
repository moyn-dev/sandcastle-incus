//! The framework reads `public/` and `resources/views/` from disk. A binary built with the
//! `embed-assets` feature carries both and writes them into its base path on start, so a release
//! ships as one file.

use std::path::{Path, PathBuf};
use std::{env, fs, io, process};

include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));

const WRITABLE_DIRECTORIES: [&str; 2] = ["storage/app", "storage/logs"];

pub fn unpack_embedded() -> io::Result<()> {
    if EMBEDDED.is_empty() {
        return Ok(());
    }

    let base = base_path()?;
    for directory in WRITABLE_DIRECTORIES {
        fs::create_dir_all(base.join(directory))?;
    }

    unpack(&base, EMBEDDED)
}

/// Writes each `(relative path, contents)` under `base`. A file that already has its contents is
/// left alone, and a changed file is replaced in one rename, so the web server and the queue
/// worker may start from the same directory at the same time.
pub fn unpack(base: &Path, files: &[(&str, &[u8])]) -> io::Result<()> {
    for (path, contents) in files {
        let target = base.join(path);
        if fs::read(&target).is_ok_and(|existing| existing == *contents) {
            continue;
        }

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut staged = target.clone().into_os_string();
        staged.push(format!(".{}.tmp", process::id()));
        fs::write(&staged, contents)?;
        fs::rename(&staged, &target)?;
    }

    Ok(())
}

// The framework resolves its base path the same way: `APP_BASE_PATH`, or the directory it starts from.
fn base_path() -> io::Result<PathBuf> {
    match env::var_os("APP_BASE_PATH") {
        Some(path) => Ok(PathBuf::from(path)),
        None => env::current_dir(),
    }
}
