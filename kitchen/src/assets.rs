//! The framework reads `public/` and `resources/views/` from disk. A binary built with the
//! `embed-assets` feature carries both and writes them into its base path before a command that
//! needs them, so a release ships as one file.

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));

const WRITABLE_DIRECTORIES: [&str; 2] = ["storage/app", "storage/logs"];

/// The embedded paths the last unpack wrote, one per line. An unpack removes what is listed here
/// and no longer embedded, and nothing else.
const MANIFEST: &str = "storage/embedded-assets";
const LOCK: &str = "storage/embedded-assets.lock";
const STAGED_SUFFIX: &str = ".unpacking";

/// What a command needs on disk before it starts.
#[derive(Debug, PartialEq, Eq)]
pub enum Needs {
    /// Help, the command list and `key:generate` touch no files, so they work in any directory.
    Nothing,
    /// The SQLite database and the logs live in `storage/`.
    Storage,
    /// The server, the queue worker and the scheduler serve pages or render views.
    PagesAndStorage,
}

/// Reads the command from the arguments after the program name the way the framework does: the
/// first argument that is not an option, `serve` when there is none. Its global options take no
/// value, so an option is never mistaken for the command.
pub fn needs<I, S>(arguments: I) -> Needs
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = None;
    for argument in arguments {
        let argument = argument.as_ref().to_string_lossy();
        if matches!(&*argument, "-h" | "--help" | "-V" | "--version") {
            return Needs::Nothing;
        }
        if command.is_none() && !argument.starts_with('-') {
            command = Some(argument.into_owned());
        }
    }

    match command.as_deref().unwrap_or("serve") {
        "serve" | "queue:work" | "schedule:work" | "schedule:run" => Needs::PagesAndStorage,
        "help" | "list" | "key:generate" => Needs::Nothing,
        _ => Needs::Storage,
    }
}

pub fn prepare(needs: Needs) -> io::Result<()> {
    if needs == Needs::Nothing || EMBEDDED.is_empty() {
        return Ok(());
    }

    let base = base_path()?;
    for directory in WRITABLE_DIRECTORIES {
        fs::create_dir_all(base.join(directory))?;
    }

    if needs == Needs::PagesAndStorage {
        unpack(&base, EMBEDDED)?;
    }

    Ok(())
}

/// Makes `base` hold exactly `files` among the paths an unpack owns. It writes each missing or
/// changed file, removes the files an earlier unpack wrote that are no longer in `files`, and
/// removes the staged files a crashed unpack left. It never touches a file it did not write.
/// Unpacks take an exclusive lock, so the server and the queue worker may start from the same
/// directory at once.
pub fn unpack(base: &Path, files: &[(&str, &[u8])]) -> io::Result<()> {
    fs::create_dir_all(base.join("storage"))?;
    let lock = File::create(base.join(LOCK))?;
    lock.lock()?;

    let previous = read_manifest(base)?;
    let current: BTreeSet<&str> = files.iter().map(|(path, _)| *path).collect();

    for (path, contents) in files {
        let target = base.join(path);
        let staged = staged(&target);
        if fs::read(&target).is_ok_and(|existing| existing == *contents) {
            remove_if_present(&staged)?;
            continue;
        }

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&staged, contents)?;
        fs::rename(&staged, &target)?;
    }

    for path in previous.iter().filter(|path| !current.contains(path.as_str())) {
        let target = base.join(path);
        remove_if_present(&staged(&target))?;
        remove_if_present(&target)?;
    }

    write_manifest(base, &current)
}

fn read_manifest(base: &Path) -> io::Result<BTreeSet<String>> {
    let contents = match fs::read_to_string(base.join(MANIFEST)) {
        Ok(contents) => contents,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error),
    };

    Ok(contents
        .lines()
        .filter(|line| is_owned(Path::new(line)))
        .map(str::to_owned)
        .collect())
}

fn write_manifest(base: &Path, paths: &BTreeSet<&str>) -> io::Result<()> {
    let manifest = base.join(MANIFEST);
    let staged = staged(&manifest);
    let contents: String = paths.iter().map(|path| format!("{path}\n")).collect();
    fs::write(&staged, contents)?;
    fs::rename(&staged, &manifest)
}

// A hand-edited manifest must not make an unpack delete outside the directories it writes.
fn is_owned(path: &Path) -> bool {
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
        && (path.starts_with("public") || path.starts_with("resources/views"))
}

fn staged(target: &Path) -> PathBuf {
    let mut staged = target.as_os_str().to_owned();
    staged.push(STAGED_SUFFIX);
    PathBuf::from(staged)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

// The framework resolves its base path the same way: `APP_BASE_PATH`, or the directory it starts from.
fn base_path() -> io::Result<PathBuf> {
    match env::var_os("APP_BASE_PATH") {
        Some(path) => Ok(PathBuf::from(path)),
        None => env::current_dir(),
    }
}
