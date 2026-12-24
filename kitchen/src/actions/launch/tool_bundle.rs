//! The tool bundle mode (#472): a Launch installs the Kitchen release's signed tool bundle on the
//! Box in place of `box.sh`'s live mise install (`images/box/README.md`, "The tool bundle on a
//! Box"). Off unless `KITCHEN_TOOL_BUNDLE_STORE` is set.
//!
//! The store is one of the two `scripts/box-tools.sh publish` fills: a directory on the
//! Kitchen's machine (`file:///<dir>`), or the assets of a GitHub release
//! (`gh:<owner>/<repo>@<tag>`), downloaded from GitHub's public release URL.
//!
//! The Kitchen keeps what it checked under its cache, content-addressed: a bundle is read from the
//! store once per digest, its signature and fields are checked at every Launch, and its payload is
//! hashed again before it is sent. The payload goes to the Box through `sc connect` from the file,
//! never through memory, and only when the Box does not hold it already.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use laravel::http::client;
use laravel::prelude::*;
use laravel::process::Process;
use laravel::stream::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::BoxName;
use super::box_files::PINS_DIGEST;
use super::run::{Failure, stop, stream};
use crate::actions::job_log::JobLog;
use crate::actions::sc;
use crate::config::launch::Launch;

const SCHEMA: &str = "sandcastle.tool-bundle/v1";
const NAMESPACE: &str = "sandcastle-tool-bundle";
const IDENTITY: &str = "tool-bundle@sandcastle";

/// Where the signed bundles are, as `scripts/box-tools.sh` names a store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Store {
    /// `file:///<dir>` or an absolute directory: `<dir>/<release>/<file>`.
    Directory(PathBuf),
    /// `gh:<owner>/<repo>@<tag>`: the assets of that release, whose tag is the bundle's release.
    GitHubRelease { repository: String, tag: String },
}

impl Store {
    pub fn parse(store: &str) -> Result<Self, String> {
        if let Some(release) = store.strip_prefix("gh:") {
            let parsed = release.split_once('@').filter(|(repository, tag)| {
                let mut parts = repository.split('/');
                let words = |part: Option<&str>| {
                    part.is_some_and(|part| {
                        !part.is_empty()
                            && part
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                    })
                };
                words(parts.next()) && words(parts.next()) && parts.next().is_none() && tag.starts_with('v')
            });
            return match parsed {
                Some((repository, tag)) => Ok(Self::GitHubRelease {
                    repository: repository.to_owned(),
                    tag: tag.to_owned(),
                }),
                None => Err(format!(
                    "KITCHEN_TOOL_BUNDLE_STORE must be file:///<dir> or gh:<owner>/<repo>@<tag>, not {store}."
                )),
            };
        }
        let directory = PathBuf::from(store.strip_prefix("file://").unwrap_or(store));
        if !directory.is_absolute() {
            return Err(format!(
                "KITCHEN_TOOL_BUNDLE_STORE must be an absolute directory, file:///<dir> or \
                 gh:<owner>/<repo>@<tag>, not {store}."
            ));
        }

        Ok(Self::Directory(directory))
    }

    /// Copies the release's `file` to `to`, hashing it as it goes. `None` when the store lacks it.
    async fn copy(&self, release: &str, file: &str, to: &Path) -> io::Result<Option<(u64, String)>> {
        match self {
            Self::Directory(directory) => {
                let from = directory.join(release).join(file);
                if !from.is_file() {
                    return Ok(None);
                }
                let to = to.to_owned();
                tokio::task::spawn_blocking(move || copy_hashing(&from, &to))
                    .await
                    .map_err(io::Error::other)?
                    .map(Some)
            }
            Self::GitHubRelease { repository, tag } => {
                let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();
                let url = format!("{web}/{repository}/releases/download/{tag}/{file}");
                let response = client::get(url)
                    .timeout(2.minutes())
                    .stream()
                    .await
                    .map_err(io::Error::other)?;
                if response.status() == 404 {
                    return Ok(None);
                }
                if !response.successful() {
                    return Err(io::Error::other(format!("GitHub answered {}", response.status())));
                }
                let mut target = File::create(to)?;
                let mut digest = Sha256::new();
                let mut size = 0;
                let mut chunks = response.chunks();
                while let Some(chunk) = chunks.next().await {
                    let chunk = chunk.map_err(io::Error::other)?;
                    digest.update(&chunk);
                    target.write_all(&chunk)?;
                    size += chunk.len() as u64;
                }
                target.sync_all()?;

                Ok(Some((size, hex(&digest.finalize()))))
            }
        }
    }
}

impl std::fmt::Display for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Directory(directory) => write!(f, "file://{}", directory.display()),
            Self::GitHubRelease { repository, tag } => write!(f, "gh:{repository}@{tag}"),
        }
    }
}

/// Where bundles come from and how they are checked: the four settings of the mode.
#[derive(Debug, Clone)]
pub struct ToolBundles {
    pub store: Store,
    pub release: String,
    pub allowed_signers: PathBuf,
    pub cache: PathBuf,
}

impl ToolBundles {
    /// The mode as the operator set it: `None` without a store. A store without its release or
    /// its signers is a mistake that stops the Launch, never a quiet fallback to mise.
    pub fn configured(settings: &Launch) -> Result<Option<Self>, String> {
        let Some(store) = settings.tool_bundle_store.as_deref().filter(|store| !store.is_empty()) else {
            return Ok(None);
        };
        let store = Store::parse(store)?;
        let (Some(release), Some(signers)) = (
            settings.tool_bundle_release.clone().filter(|value| !value.is_empty()),
            settings
                .tool_bundle_allowed_signers
                .clone()
                .filter(|value| !value.is_empty()),
        ) else {
            return Err(
                "KITCHEN_TOOL_BUNDLE_STORE is set without KITCHEN_TOOL_BUNDLE_RELEASE and \
                        KITCHEN_TOOL_BUNDLE_ALLOWED_SIGNERS. An operator must set all three, or none."
                    .to_owned(),
            );
        };
        if let Store::GitHubRelease { tag, .. } = &store
            && *tag != release
        {
            return Err(format!(
                "KITCHEN_TOOL_BUNDLE_STORE is the GitHub release {tag}, and KITCHEN_TOOL_BUNDLE_RELEASE is {release}: \
                 a release's bundle is published under its own tag."
            ));
        }
        let cache = settings
            .tool_bundle_cache
            .clone()
            .filter(|value| !value.is_empty())
            .map_or_else(|| laravel::config().app.storage_path("app/tool-bundles"), PathBuf::from);

        Ok(Some(Self {
            store,
            release,
            allowed_signers: PathBuf::from(signers),
            cache,
        }))
    }

    /// The release's bundle for `arch`, checked, with its payload in the cache. Reads the store
    /// only for what the cache lacks or holds damaged.
    pub async fn bundle(&self, arch: LinuxArch) -> Result<Bundle, Refused> {
        let name = format!("sandcastle-tools-{}-linux-{arch}", self.release);
        let what = format!("The tool bundle {} for linux-{arch}", self.release);
        let manifests = self.cache.join("manifests").join(&self.release);
        fs::create_dir_all(&manifests).map_err(|error| Refused::io(&what, &error))?;
        fs::create_dir_all(self.cache.join("payloads")).map_err(|error| Refused::io(&what, &error))?;
        // One Launch at a time reads the store, so two first Launches fetch a bundle once.
        let lock = File::create(self.cache.join(".lock")).map_err(|error| Refused::io(&what, &error))?;
        let lock = tokio::task::spawn_blocking(move || lock.lock().map(|()| lock))
            .await
            .map_err(|error| Refused::Unreadable {
                what: what.clone(),
                why: error.to_string(),
            })?
            .map_err(|error| Refused::io(&what, &error))?;

        let cached = (
            manifests.join(format!("{name}.json")),
            manifests.join(format!("{name}.json.sig")),
        );
        let mut fetched_manifest = false;
        let (manifest_bytes, manifest) = match self.checked(&cached.0, &cached.1, arch, &what).await {
            Ok(found) => found,
            Err(_) => {
                let part = |path: &Path| path.with_extension(format!("part.{}", std::process::id()));
                let (json, sig) = (part(&cached.0), part(&cached.1));
                for (file, to) in [(format!("{name}.json"), &json), (format!("{name}.json.sig"), &sig)] {
                    let copied = self.store.copy(&self.release, &file, to).await;
                    if !matches!(copied, Ok(Some(_))) {
                        let _ = (fs::remove_file(&json), fs::remove_file(&sig));
                    }
                    match copied {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            return Err(Refused::Missing {
                                what,
                                store: self.store.to_string(),
                            });
                        }
                        Err(error) => return Err(Refused::io(&what, &error)),
                    }
                }
                let found = self.checked(&json, &sig, arch, &what).await;
                if found.is_ok() {
                    fs::rename(&json, &cached.0).map_err(|error| Refused::io(&what, &error))?;
                    fs::rename(&sig, &cached.1).map_err(|error| Refused::io(&what, &error))?;
                } else {
                    let _ = (fs::remove_file(&json), fs::remove_file(&sig));
                }
                fetched_manifest = true;
                found?
            }
        };

        let payload = self.cache.join("payloads").join(format!("{}.tar.zst", manifest.sha256));
        let mut fetched_payload = false;
        if payload.is_file() {
            let (size, sha256) = hash_file(&payload).await.map_err(|error| Refused::io(&what, &error))?;
            if size != manifest.size || sha256 != manifest.sha256 {
                // A damaged cache is the Kitchen's own: it is read again from the store.
                fs::remove_file(&payload).map_err(|error| Refused::io(&what, &error))?;
            }
        }
        if !payload.is_file() {
            self.fetch(&payload, &manifest, &what).await?;
            fetched_payload = true;
        }
        drop(lock);

        Ok(Bundle {
            what,
            manifest,
            manifest_bytes,
            payload,
            fetched: fetched_manifest || fetched_payload,
        })
    }

    /// The manifest at `json`, signed by an allowed signer, for this release, architecture and the
    /// pins of the Box files this Kitchen sends.
    async fn checked(
        &self,
        json: &Path,
        sig: &Path,
        arch: LinuxArch,
        what: &str,
    ) -> Result<(Vec<u8>, Manifest), Refused> {
        let bytes = fs::read(json).map_err(|error| Refused::io(what, &error))?;
        let verified = Process::new([
            "ssh-keygen".to_owned(),
            "-Y".to_owned(),
            "verify".to_owned(),
            "-f".to_owned(),
            self.allowed_signers.display().to_string(),
            "-I".to_owned(),
            IDENTITY.to_owned(),
            "-n".to_owned(),
            NAMESPACE.to_owned(),
            "-s".to_owned(),
            sig.display().to_string(),
        ])
        .input(bytes.clone())
        .timeout(30.seconds())
        .run()
        .await
        .map_err(|error| Refused::Unreadable {
            what: what.to_owned(),
            why: error.to_string(),
        })?;
        if !verified.successful() {
            return Err(Refused::Signature {
                what: what.to_owned(),
                signers: self.allowed_signers.display().to_string(),
            });
        }
        let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|error| Refused::Manifest {
            what: what.to_owned(),
            why: error.to_string(),
        })?;
        manifest.fits(&self.release, arch, what)?;

        Ok((bytes, manifest))
    }

    async fn fetch(&self, to: &Path, manifest: &Manifest, what: &str) -> Result<(), Refused> {
        let part = to.with_extension(format!("part.{}", std::process::id()));
        let copied = self.store.copy(&self.release, &manifest.artifact_uri, &part).await;
        let (size, sha256) = match copied {
            Ok(Some(found)) => found,
            Ok(None) => {
                return Err(Refused::Missing {
                    what: what.to_owned(),
                    store: self.store.to_string(),
                });
            }
            Err(error) => {
                let _ = fs::remove_file(&part);
                return Err(Refused::io(what, &error));
            }
        };
        if size != manifest.size || sha256 != manifest.sha256 {
            let _ = fs::remove_file(&part);
            return Err(Refused::Payload {
                what: what.to_owned(),
                size,
                sha256,
                want_size: manifest.size,
                want_sha256: manifest.sha256.clone(),
            });
        }
        fs::rename(&part, to).map_err(|error| Refused::io(what, &error))
    }
}

/// A Linux architecture as the bundles name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinuxArch {
    Amd64,
    Arm64,
}

impl std::fmt::Display for LinuxArch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Amd64 => "amd64",
            Self::Arm64 => "arm64",
        })
    }
}

/// The manifest `scripts/box-tools.sh build` writes: the ToolBundle of the plan, every field.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: String,
    pub release: String,
    pub linux_arch: LinuxArch,
    pub pins_digest: String,
    pub tools: Vec<Tool>,
    pub format: String,
    pub artifact_uri: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    pub version: String,
}

impl Manifest {
    fn fits(&self, release: &str, arch: LinuxArch, what: &str) -> Result<(), Refused> {
        let wrong = |why: String| Refused::Manifest {
            what: what.to_owned(),
            why,
        };
        let name = format!("sandcastle-tools-{release}-linux-{arch}.tar.zst");
        if self.schema != SCHEMA || self.format != "tar+zstd" {
            return Err(wrong(format!(
                "it is {} of {}, not {SCHEMA} of tar+zstd",
                self.schema, self.format
            )));
        }
        if self.release != release || self.linux_arch != arch || self.artifact_uri != name {
            return Err(wrong(format!(
                "it names {} for linux-{} ({})",
                self.release, self.linux_arch, self.artifact_uri
            )));
        }
        if self.pins_digest != PINS_DIGEST {
            return Err(wrong(format!(
                "it was built from the pins {}, and this Kitchen's Box files carry {PINS_DIGEST}",
                self.pins_digest
            )));
        }
        if self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(wrong("its sha256 is no 64 lower-case hex digits".to_owned()));
        }

        Ok(())
    }
}

/// A checked bundle whose payload is in the cache.
#[derive(Debug, Clone)]
pub struct Bundle {
    /// "The tool bundle <release> for linux-<arch>", for sentences.
    pub what: String,
    pub manifest: Manifest,
    pub manifest_bytes: Vec<u8>,
    pub payload: PathBuf,
    /// Whether this call read the store.
    pub fetched: bool,
}

/// Why no bundle can be installed. Each sentence names the release; a Launch may be tried again.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("{what} is not in the store {store}. An operator must publish it with scripts/box-tools.sh publish.")]
    Missing { what: String, store: String },
    #[error("{what}: its manifest is not signed by a key of {signers}.")]
    Signature { what: String, signers: String },
    #[error("{what}: its manifest does not fit this Kitchen: {why}.")]
    Manifest { what: String, why: String },
    #[error(
        "{what}: the store's payload is {size} bytes with sha256 {sha256}, not the manifest's {want_size} bytes \
         with sha256 {want_sha256}."
    )]
    Payload {
        what: String,
        size: u64,
        sha256: String,
        want_size: u64,
        want_sha256: String,
    },
    #[error("{what} could not be read: {why}.")]
    Unreadable { what: String, why: String },
}

impl Refused {
    fn io(what: &str, error: &io::Error) -> Self {
        Self::Unreadable {
            what: what.to_owned(),
            why: error.to_string(),
        }
    }
}

/// What `install-bundle.sh probe` printed: the Box's architecture, the bundle it runs from when it
/// has one (no later bundle is installed there), and the staged bundles it holds intact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Holds {
    pub arch: Option<LinuxArch>,
    pub current: Option<String>,
    /// The Box's T3 serves and it has no bundle: it installs none, so none is sent (#574).
    pub t3_serves: bool,
    pub digests: Vec<String>,
}

impl Holds {
    pub fn parse(output: &str) -> Self {
        let mut holds = Self::default();
        for line in output.lines() {
            if let Some(arch) = line.strip_prefix("tool-bundle: arch ") {
                holds.arch = match arch.trim() {
                    "amd64" => Some(LinuxArch::Amd64),
                    "arm64" => Some(LinuxArch::Arm64),
                    _ => None,
                };
            } else if line.trim_end() == "tool-bundle: t3 serves" {
                holds.t3_serves = true;
            } else if let Some(digest) = line.strip_prefix("tool-bundle: current ") {
                holds.current = Some(digest.trim().to_owned());
            } else if let Some(digest) = line.strip_prefix("tool-bundle: holds ") {
                holds.digests.push(digest.trim().to_owned());
            }
        }

        holds
    }
}

/// The command that hands the Box the manifest, and the payload on stdin when `payload`.
pub fn receive_command(bundle: &Bundle, payload: bool) -> String {
    use base64::Engine as _;
    let manifest = base64::engine::general_purpose::STANDARD.encode(&bundle.manifest_bytes);
    format!(
        "bash ~/.kitchen-setup/box/install-bundle.sh receive {manifest}{} 2>&1",
        if payload { " --payload" } else { "" }
    )
}

/// Phase 2 of a Launch in the tool bundle mode, after the files: asks the Box what it runs and
/// holds, checks the release's bundle, and sends the Box the manifest and, when it lacks it, the
/// payload. `box.sh`'s step tools installs it. A Box that has a bundle gets none: its tools move by
/// mise at every Launch, so the store and the cache are not read for it.
pub(super) async fn deliver(bundles: &ToolBundles, name: &BoxName, log: &mut JobLog) -> Result<(), Failure> {
    let probe = sc::connect(name, "bash ~/.kitchen-setup/box/install-bundle.sh probe 2>&1")?
        .timeout(1.minutes())
        .run()
        .await?;
    let holds = Holds::parse(&probe.output());
    let Some(arch) = holds.arch.filter(|_| probe.successful()) else {
        return stop(format!(
            "The Box did not say which architecture it runs, so no tool bundle of {} was sent. Launching again \
             asks again.",
            bundles.release
        ));
    };
    if let Some(current) = &holds.current {
        log.say(format!(
            "The Box has the tool bundle {} already: no bundle was sent, and its tools move by mise.",
            current.get(..12).unwrap_or(current)
        ))
        .await?;
        return Ok(());
    }
    if holds.t3_serves {
        log.say("T3 serves on the Box, which gets its first tool bundle only before T3 starts: no bundle was sent, and its tools move by mise.")
            .await?;
        return Ok(());
    }
    let bundle = match bundles.bundle(arch).await {
        Ok(bundle) => bundle,
        Err(refused) => {
            return stop(format!(
                "{refused} No tool was installed; the Box keeps the tools it had. Launching again tries again."
            ));
        }
    };
    let digest = &bundle.manifest.sha256;
    log.say(format!(
        "{} (sha256 {}): {}.",
        bundle.what,
        &digest[..12],
        if bundle.fetched {
            "read from the store and checked"
        } else {
            "checked, from the Kitchen's cache"
        }
    ))
    .await?;

    let held = holds.digests.iter().any(|held| held == digest);
    let began = Instant::now();
    let process = if held {
        sc::connect(name, &receive_command(&bundle, false))?.timeout(1.minutes())
    } else {
        sc::connect_from_file(name, &receive_command(&bundle, true), &bundle.payload)?.timeout(20.minutes())
    };
    let exit = stream(process, log, |_| {}).await?;
    if exit != Some(0) {
        return stop(format!(
            "{} did not reach the Box intact. The Box keeps the tools it had; launching again sends it again.",
            bundle.what
        ));
    }
    log.say(if held {
        "The Box holds this bundle already: only its manifest was sent.".to_owned()
    } else {
        format!(
            "Sent to the Box: {} bytes in {} s.",
            bundle.manifest.size,
            began.elapsed().as_secs()
        )
    })
    .await?;

    Ok(())
}

async fn hash_file(path: &Path) -> io::Result<(u64, String)> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut file = File::open(path)?;
        hash_reader(&mut file, &mut io::sink())
    })
    .await
    .map_err(io::Error::other)?
}

fn copy_hashing(from: &Path, to: &Path) -> io::Result<(u64, String)> {
    let mut source = File::open(from)?;
    let mut target = File::create(to)?;
    let result = hash_reader(&mut source, &mut target)?;
    target.sync_all()?;

    Ok(result)
}

fn hash_reader(source: &mut impl Read, target: &mut impl Write) -> io::Result<(u64, String)> {
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    let mut size = 0;
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        target.write_all(&buffer[..read])?;
        size += read as u64;
    }

    Ok((size, hex(&digest.finalize())))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
