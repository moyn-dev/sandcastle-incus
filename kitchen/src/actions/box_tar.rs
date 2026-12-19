//! Bringing a Box's sessions to the Kitchen as one tar: the Box packs them, `sc connect` streams
//! the tar, the Kitchen hashes and compresses it as it arrives, and reads the stored file back to
//! check it. The delete does it once before the Machine goes (`actions::delete`), and a capture
//! does it while the Box runs (`actions::session_capture`, #436), each into a tar file of its own
//! on the Box, so the two never write one file.

use std::io::Write;
use std::sync::{Arc, LazyLock, Mutex};

use laravel::prelude::*;
use laravel::process::{OutputKind, ProcessTimedOut};
use laravel::storage::{self, Bytes};
use laravel::stream::{StreamExt, TryStreamExt, stream};
use sha2::{Digest, Sha256};

use crate::actions::agent_sessions::native::{NATIVE, Native, Store};
use crate::actions::launch::BoxName;
use crate::actions::sc;

/// Packs the sessions into the tar of its first argument's kind (`capture`, or the delete's
/// without one) and prints its sha256 and size: the files of every native agent that keeps lines,
/// and copies of every SQLite database (agy's conversations, T3's state), made with SQLite's
/// backup, never as files, since an agent may be writing them. Run with `bash -s`. Derived from
/// [`NATIVE`] (#468).
pub static PACK: LazyLock<String> = LazyLock::new(|| {
    let lines = paths(Store::is_lines);
    let backups: String = NATIVE
        .iter()
        .filter(|native| matches!(native.store, Store::Steps))
        .map(|native| {
            format!(
                r#"for f in {directory}/{pattern}; do
  [ -f "$f" ] || continue
  mkdir -p "$t/${{f%/*}}"
  backup "$PWD/$f" "$t/$f"
done
"#,
                directory = native.directory(),
                pattern = native.pattern(),
            )
        })
        .collect();
    let copied: String = NATIVE
        .iter()
        .filter(|native| matches!(native.store, Store::Steps))
        .map(|native| format!(" {}", top(native.directory())))
        .collect();

    format!(
        r#"set -euo pipefail
out="$HOME/.kitchen-archive.tar"
[ "${{1:-}}" = capture ] && out="$HOME/.kitchen-capture.tar"
cd "$HOME"
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
backup() {{
  python3 -I -c 'import sqlite3, sys; s = sqlite3.connect("file:" + sys.argv[1] + "?mode=ro", uri=True); d = sqlite3.connect(sys.argv[2]); s.backup(d); d.close()' "$1" "$2"
}}
mkdir -p "$t/.t3/userdata"
db=.t3/userdata/statev2.sqlite
if [ -f "$db" ]; then
  backup "$PWD/$db" "$t/$db"
fi
{backups}copies=(.t3)
for c in{copied}; do [ -e "$t/$c" ] && copies+=("$c"); done
set --
for p in {lines}; do [ -e "$p" ] && set -- "$@" "$p"; done
rm -f "$out"
# A transcript appended to while tar reads it makes tar exit 1; the archive is still whole.
tar -c -f "$out" "$@" -C "$t" "${{copies[@]}}" || [ $? -eq 1 ]
printf '%s %s\n' "$(sha256sum < "$out" | cut -d ' ' -f 1)" "$(wc -c < "$out")"
"#
    )
});

/// What a capture asks first: a hash of the names, sizes and times of the files `PACK` packs, a
/// database's write-ahead log included. The same answer as last time means nothing changed, and
/// nothing is fetched. Run with `bash -s`.
pub static FINGERPRINT: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"cd "$HOME" || exit 1
set --
for p in {natives} .t3/userdata/statev2.sqlite .t3/userdata/statev2.sqlite-wal; do [ -e "$p" ] && set -- "$@" "$p"; done
[ $# -gt 0 ] || {{ echo none; exit 0; }}
find "$@" -type f -printf '%p %s %T@\n' 2>/dev/null </dev/null | LC_ALL=C sort | sha256sum | cut -d ' ' -f 1
"#,
        natives = paths(|_| true),
    )
});

/// The directories of the native agents whose store `keep` takes, as a shell lists them.
fn paths(keep: impl Fn(&Store) -> bool) -> String {
    NATIVE
        .iter()
        .filter(|native| keep(&native.store))
        .map(Native::directory)
        .collect::<Vec<_>>()
        .join(" ")
}

/// A path's first part.
fn top(path: &str) -> &str {
    path.split('/').next().unwrap_or(path)
}

/// zstd's level. JSON lines compress well at any level. The process's output is not held back
/// while the Kitchen compresses, so the level must keep up with the connection, or the backlog
/// grows in the worker's memory.
const LEVEL: i32 = 3;

/// Which tar on the Box: the delete's or a capture's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarFile {
    Delete,
    Capture,
}

impl TarFile {
    /// Where the Box writes it, in its login user's home.
    pub fn on_box(self) -> &'static str {
        match self {
            Self::Delete => "~/.kitchen-archive.tar",
            Self::Capture => "~/.kitchen-capture.tar",
        }
    }

    fn pack_command(self) -> &'static str {
        match self {
            Self::Delete => "bash -s",
            Self::Capture => "bash -s -- capture",
        }
    }
}

/// What the Box said of its tar, or what arrived of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tar {
    pub sha256: String,
    pub bytes: u64,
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

/// Why the Box did not name a tar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotPacked {
    TimedOut,
    Failed,
    Unnamed,
}

/// The Box packs its sessions. What it printed on stderr comes back either way, for a log.
pub async fn pack(name: &BoxName, file: TarFile) -> laravel::Result<(Result<Tar, NotPacked>, String)> {
    let packed = sc::connect(name, file.pack_command())?
        .input(PACK.as_str())
        .timeout(10.minutes())
        .run()
        .await;
    let result = match packed {
        Ok(result) => result,
        Err(error) if error.is::<ProcessTimedOut>() => return Ok((Err(NotPacked::TimedOut), String::new())),
        Err(error) => return Err(error),
    };
    let stderr = result.error_output();
    if !result.successful() {
        return Ok((Err(NotPacked::Failed), stderr.into_owned()));
    }
    let tar = result
        .output()
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .and_then(Tar::parse)
        .ok_or(NotPacked::Unnamed);

    Ok((tar, stderr.into_owned()))
}

/// What one fetch brought.
pub enum Fetched {
    /// `sc` could not be started, with why.
    NotRun(String),
    /// What arrived, `None` when `sc` did not finish, and what it printed on stderr.
    Ran(Option<Tar>, String),
}

/// `sc connect -q <box> -- cat` streams the tar; it is hashed as it arrives and stored
/// compressed at `path`.
pub async fn fetch(name: &BoxName, file: TarFile, path: &str) -> laravel::Result<Fetched> {
    let mut running = match sc::connect(name, &format!("cat {}", file.on_box()))?
        .timeout(15.minutes())
        .quietly()
        .start()
    {
        Ok(running) => running,
        Err(error) => return Ok(Fetched::NotRun(error.to_string())),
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
        Err(error) => return Err(error),
    };
    let errors = String::from_utf8_lossy(&stderr.lock().unwrap()).into_owned();
    if exit != Some(0) {
        return Ok(Fetched::Ran(None, errors));
    }
    let arrived = std::mem::take(&mut *arrived.lock().unwrap());

    Ok(Fetched::Ran(Some(arrived.tar()), errors))
}

/// The stored file decompressed, as it would be read back.
pub async fn verify(path: &str) -> laravel::Result<Tar> {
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
