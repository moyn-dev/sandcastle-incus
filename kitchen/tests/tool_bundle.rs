//! The tool bundle mode (#472): the Kitchen's cache of signed bundles, and a Launch that sends one.
//! The bundles are signed here with a key made for the test, with the real `ssh-keygen`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use app::actions::launch::{Holds, LinuxArch, PINS_DIGEST, Refused, Store as BundleStore, ToolBundles};
use app::models::{Job, JobLine, JobState};
use laravel::http::client;
use laravel::process::{self, Invocation};
use laravel::testing::prelude::*;
use serde_json::json;
use sha2::{Digest, Sha256};

const RELEASE: &str = "v9.8.7";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const SIMULATE_TOKEN: &str = "e2e-shared-secret";

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn payload() -> Vec<u8> {
    b"the payload of a tool bundle".repeat(1000)
}

/// A store with one signed bundle for amd64, as `scripts/box-tools.sh publish` leaves it, the
/// allowed signers that trust its key, and a cache beside it. Removed when dropped.
struct Store {
    dir: PathBuf,
}

impl Store {
    fn dir_of(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("kitchen-tool-bundle-{name}-{}", std::process::id()))
    }

    fn new(name: &str) -> Self {
        let store = Self {
            dir: Self::dir_of(name),
        };
        let _ = fs::remove_dir_all(&store.dir);
        fs::create_dir_all(store.release_dir()).unwrap();
        keygen(&store.key());
        let public = fs::read_to_string(store.key().with_extension("pub")).unwrap();
        fs::write(store.signers(), format!("tool-bundle@sandcastle {public}")).unwrap();
        store.publish(LinuxArch::Amd64, |_| {});
        store
    }

    fn key(&self) -> PathBuf {
        self.dir.join("key")
    }

    fn signers(&self) -> PathBuf {
        self.dir.join("allowed_signers")
    }

    fn release_dir(&self) -> PathBuf {
        self.dir.join("store").join(RELEASE)
    }

    fn name(arch: LinuxArch) -> String {
        format!("sandcastle-tools-{RELEASE}-linux-{arch}")
    }

    /// Writes the bundle for `arch`, with `edit` applied to its manifest, and signs it.
    fn publish(&self, arch: LinuxArch, edit: impl FnOnce(&mut serde_json::Value)) {
        let name = Self::name(arch);
        let bytes = payload();
        let mut manifest = json!({
            "schema": "sandcastle.tool-bundle/v1",
            "release": RELEASE,
            "linux_arch": arch.to_string(),
            "pins_digest": PINS_DIGEST,
            "tools": [{"name": "claude", "version": "2.1.336"}, {"name": "mise", "version": "2026.1.1"}],
            "format": "tar+zstd",
            "artifact_uri": format!("{name}.tar.zst"),
            "size": bytes.len(),
            "sha256": sha256(&bytes),
        });
        edit(&mut manifest);
        let json = self.release_dir().join(format!("{name}.json"));
        fs::write(self.release_dir().join(format!("{name}.tar.zst")), &bytes).unwrap();
        fs::write(&json, serde_json::to_vec(&manifest).unwrap()).unwrap();
        sign(&self.key(), &json);
    }

    fn bundles(&self) -> ToolBundles {
        ToolBundles {
            store: BundleStore::Directory(self.dir.join("store")),
            release: RELEASE.to_owned(),
            allowed_signers: self.signers(),
            cache: self.dir.join("cache"),
        }
    }

    fn cached_payload(&self) -> PathBuf {
        self.dir
            .join("cache/payloads")
            .join(format!("{}.tar.zst", sha256(&payload())))
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn keygen(key: &Path) {
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
        .arg(key)
        .status()
        .unwrap();
    assert!(made.success());
}

fn sign(key: &Path, file: &Path) {
    let _ = fs::remove_file(file.with_extension("json.sig"));
    let signed = Command::new("ssh-keygen")
        .args(["-q", "-Y", "sign", "-n", "sandcastle-tool-bundle", "-f"])
        .arg(key)
        .arg(file)
        .status()
        .unwrap();
    assert!(signed.success());
}

#[test]
fn the_kitchen_embeds_the_pins_digest_box_tools_computes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let out = Command::new("bash")
        .arg(root.join("scripts/box-tools.sh"))
        .arg("pins-digest")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), PINS_DIGEST);
}

#[test]
fn the_probe_says_the_boxs_architecture_and_what_it_holds() {
    let holds = Holds::parse("sc: noise\ntool-bundle: arch arm64\ntool-bundle: holds abc\ntool-bundle: holds def\n");
    assert_eq!(holds.arch, Some(LinuxArch::Arm64));
    assert_eq!(holds.digests, ["abc", "def"]);
    assert_eq!(holds.current, None);
    let current = Holds::parse("tool-bundle: arch amd64\ntool-bundle: current abc\n");
    assert_eq!(current.current.as_deref(), Some("abc"));
    assert_eq!(Holds::parse("tool-bundle: arch riscv64\n").arch, None);
    let serving = Holds::parse("tool-bundle: arch amd64\ntool-bundle: t3 serves\n");
    assert!(serving.t3_serves && serving.current.is_none());
}

#[laravel::test]
async fn a_bundle_is_read_from_the_store_once_and_then_from_the_cache(_app: Application) -> laravel::Result<()> {
    let store = Store::new("once");
    let first = store.bundles().bundle(LinuxArch::Amd64).await.expect("a bundle");
    assert!(first.fetched);
    assert_eq!(fs::read(&first.payload)?, payload());
    assert_eq!(first.manifest.release, RELEASE);

    // The store is gone: a second Launch needs nothing from it.
    fs::remove_dir_all(store.release_dir())?;
    let second = store
        .bundles()
        .bundle(LinuxArch::Amd64)
        .await
        .expect("a bundle from the cache");
    assert!(!second.fetched);
    assert_eq!(second.payload, first.payload);

    Ok(())
}

#[laravel::test]
async fn a_damaged_cache_is_read_again_from_the_store(_app: Application) -> laravel::Result<()> {
    let store = Store::new("damaged");
    store.bundles().bundle(LinuxArch::Amd64).await.expect("a bundle");
    fs::write(store.cached_payload(), b"something else")?;

    let again = store.bundles().bundle(LinuxArch::Amd64).await.expect("a bundle");
    assert!(again.fetched);
    assert_eq!(fs::read(store.cached_payload())?, payload());

    Ok(())
}

#[laravel::test]
async fn a_missing_bundle_names_its_release_and_architecture(_app: Application) -> laravel::Result<()> {
    let store = Store::new("missing");
    let refused = store
        .bundles()
        .bundle(LinuxArch::Arm64)
        .await
        .expect_err("no arm64 bundle");
    assert!(matches!(refused, Refused::Missing { .. }));
    assert!(
        refused.to_string().starts_with(&format!(
            "The tool bundle {RELEASE} for linux-arm64 is not in the store"
        )),
        "{refused}"
    );

    Ok(())
}

#[laravel::test]
async fn a_truncated_payload_is_refused_and_not_cached(_app: Application) -> laravel::Result<()> {
    let store = Store::new("truncated");
    let path = store
        .release_dir()
        .join(format!("{}.tar.zst", Store::name(LinuxArch::Amd64)));
    fs::write(&path, &payload()[..100])?;

    let refused = store
        .bundles()
        .bundle(LinuxArch::Amd64)
        .await
        .expect_err("a short payload");
    assert!(matches!(refused, Refused::Payload { size: 100, .. }), "{refused}");
    assert!(!store.cached_payload().exists());
    assert_eq!(
        fs::read_dir(store.dir.join("cache/payloads"))?.count(),
        0,
        "no part file is left"
    );

    Ok(())
}

#[laravel::test]
async fn a_manifest_signed_by_another_key_is_refused(_app: Application) -> laravel::Result<()> {
    let store = Store::new("signature");
    let other = store.dir.join("other-key");
    keygen(&other);
    sign(
        &other,
        &store
            .release_dir()
            .join(format!("{}.json", Store::name(LinuxArch::Amd64))),
    );

    let refused = store
        .bundles()
        .bundle(LinuxArch::Amd64)
        .await
        .expect_err("a foreign signature");
    assert!(matches!(refused, Refused::Signature { .. }), "{refused}");
    assert!(!store.cached_payload().exists(), "nothing of it is read");

    Ok(())
}

#[laravel::test]
async fn a_manifest_that_does_not_fit_this_kitchen_is_refused(_app: Application) -> laravel::Result<()> {
    let edits: [(&str, Edit); 4] = [
        ("another architecture", |m| m["linux_arch"] = json!("arm64")),
        ("other pins", |m| m["pins_digest"] = json!("sha256:00")),
        ("another release", |m| m["release"] = json!("v1.0.0")),
        ("an unknown field", |m| m["extra"] = json!(1)),
    ];
    for (case, edit) in edits {
        let store = Store::new("fit");
        store.publish(LinuxArch::Amd64, edit);
        let refused = store.bundles().bundle(LinuxArch::Amd64).await.expect_err(case);
        assert!(matches!(refused, Refused::Manifest { .. }), "{case}: {refused}");
    }

    Ok(())
}

#[laravel::test]
async fn two_launches_at_once_read_the_store_once(_app: Application) -> laravel::Result<()> {
    let store = Store::new("concurrent");
    let (bundles_a, bundles_b) = (store.bundles(), store.bundles());
    let (a, b) = tokio::join!(bundles_a.bundle(LinuxArch::Amd64), bundles_b.bundle(LinuxArch::Amd64));
    let (a, b) = (a.expect("a"), b.expect("b"));
    assert_eq!([a.fetched, b.fetched].iter().filter(|fetched| **fetched).count(), 1);
    assert_eq!(fs::read(&a.payload)?, payload());

    Ok(())
}

/// A change to a manifest before it is signed.
type Edit = fn(&mut serde_json::Value);

// A Launch in the tool bundle mode, with a fake Launch Project.

fn kitchen() -> laravel::foundation::ApplicationBuilder {
    app::testing::configure().with_envs([
        ("APP_URL", "https://kitchen.example.dev"),
        ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ("KITCHEN_SC_BIN", "sc"),
        ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
    ])
}

fn plain_app() -> Application {
    kitchen().create()
}

fn half_set_app() -> Application {
    kitchen().with_env("KITCHEN_TOOL_BUNDLE_STORE", "/nowhere").create()
}

/// A Kitchen in the mode, over the store `launch`, which the test removes.
fn bundle_app() -> Application {
    let store = Store::new("launch");
    let dir = store.dir.clone();
    std::mem::forget(store);
    kitchen()
        .with_envs([
            (
                "KITCHEN_TOOL_BUNDLE_STORE",
                format!("file://{}", dir.join("store").display()),
            ),
            ("KITCHEN_TOOL_BUNDLE_RELEASE", RELEASE.to_owned()),
            (
                "KITCHEN_TOOL_BUNDLE_ALLOWED_SIGNERS",
                dir.join("allowed_signers").display().to_string(),
            ),
            ("KITCHEN_TOOL_BUNDLE_CACHE", dir.join("cache").display().to_string()),
        ])
        .create()
}

/// A Kitchen in the mode whose store holds nothing, so any read of a bundle fails.
fn empty_store_app() -> Application {
    kitchen()
        .with_envs([
            (
                "KITCHEN_TOOL_BUNDLE_STORE",
                "file:///nowhere/kitchen-tool-bundles".to_owned(),
            ),
            ("KITCHEN_TOOL_BUNDLE_RELEASE", RELEASE.to_owned()),
            (
                "KITCHEN_TOOL_BUNDLE_ALLOWED_SIGNERS",
                "/nowhere/allowed_signers".to_owned(),
            ),
            (
                "KITCHEN_TOOL_BUNDLE_CACHE",
                Store::dir_of("empty").join("cache").display().to_string(),
            ),
        ])
        .create()
}

#[laravel::test(app = empty_store_app)]
async fn a_box_with_a_bundle_gets_none_and_the_store_is_not_read(app: Application) -> laravel::Result<()> {
    let processes = sc("tool-bundle: arch amd64\ntool-bundle: current 0123456789abcdef\n", "");
    let job = launch(&app).await?;
    let text = log_since(&job).await?;

    assert_eq!(job.state, JobState::Done, "{:?} {text}", job.failure);
    assert!(
        commands(&processes)
            .iter()
            .all(|command| !command.contains("install-bundle.sh receive")),
        "no manifest and no payload go to a Box that has a bundle"
    );
    assert!(
        text.contains(
            "The Box has the tool bundle 0123456789ab already: no bundle was sent, and its tools move by mise."
        ),
        "{text}"
    );
    assert!(
        !Store::dir_of("empty").join("cache").exists(),
        "nothing was fetched into the cache"
    );

    Ok(())
}

async fn launch(app: &Application) -> laravel::Result<Job> {
    let signed_in = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "bob"),
            ("read", "moyn-dev/kitchen"),
            ("issues", "moyn-dev/kitchen#7"),
        ])
        .await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&signed_in)
        .await;

    Ok(Job::query().order_by(Job::id.desc()).first().await?.expect("a job"))
}

async fn log_since(job: &Job) -> laravel::Result<String> {
    Ok(JobLine::query()
        .order_by(JobLine::id.asc())
        .get()
        .await?
        .into_iter()
        .filter(|line| line.job_id == job.id)
        .map(|line| line.text + "\n")
        .collect())
}

/// A Launch Project whose one Box answers the probe with `probe` and takes a payload with `receive`.
fn sc(probe: &str, receive: impl Into<process::FakeHandler>) -> process::ProcessFake {
    let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [
        { "name": BOX, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }] }] })
    .to_string();
    process::fake()
        .with("sc ls --json *", listing)
        .with(format!("sc connect -q {PROJECT}/{BOX} -- true").as_str(), "")
        .with("sc connect -q * tar -x -C *", "")
        .with("sc connect -q *install-bundle.sh probe*", probe.to_owned())
        .with(
            "/bin/sh -c * sc connect -q *install-bundle.sh receive *--payload*",
            receive,
        )
        .with("sc connect -q *install-bundle.sh receive *", "")
        .with(
            "sc connect -q *box.sh secrets*",
            "-- tools: the tool bundle\n   done 1s\n== 4. box\nThread path: /threads/abc\n== 5. pairing\n\
             Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=ghu_PairingToken1234567890\n\
             App link: t3code://pair?token=ghu_PairingToken1234567890\n",
        )
        .with("ssh-keygen *", "")
        .with("sc connect -q *bash -s*", "")
}

fn commands(processes: &process::ProcessFake) -> Vec<String> {
    processes.ran().iter().map(|p| p.command().to_owned()).collect()
}

#[laravel::test(app = half_set_app)]
async fn a_half_set_mode_stops_the_launch_before_anything_is_made(app: Application) -> laravel::Result<()> {
    let processes = sc("", "");
    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.failure
            .as_deref()
            .unwrap_or_default()
            .contains("KITCHEN_TOOL_BUNDLE_RELEASE"),
        "{:?}",
        job.failure
    );
    assert!(
        commands(&processes)
            .iter()
            .all(|command| !command.contains("sc create"))
    );

    Ok(())
}

#[laravel::test(app = plain_app)]
async fn a_launch_without_the_mode_sends_no_bundle(app: Application) -> laravel::Result<()> {
    let processes = sc("", "");
    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    assert!(
        commands(&processes)
            .iter()
            .all(|command| !command.contains("install-bundle"))
    );

    Ok(())
}

#[laravel::test(app = bundle_app)]
async fn a_launch_streams_the_payload_only_to_a_box_that_lacks_it(app: Application) -> laravel::Result<()> {
    let store = Store {
        dir: Store::dir_of("launch"),
    };
    let digest = sha256(&payload());

    // The first Launch: the Box holds nothing, and gets the payload from the cache's file.
    let processes = sc("tool-bundle: arch amd64\n", |process: &Invocation| {
        let file = process.env("KITCHEN_STDIN_FILE").expect("the payload's file");
        assert_eq!(fs::read(file).unwrap(), payload());
        process::result().output("tool-bundle: received\n")
    });
    let job = launch(&app).await?;
    let text = log_since(&job).await?;
    assert_eq!(job.state, JobState::Done, "{:?} {text}", job.failure);
    let ran = commands(&processes);
    let at = |part: &str| {
        ran.iter()
            .position(|command| command.contains(part))
            .unwrap_or_else(|| panic!("{part}: {ran:?}"))
    };
    assert!(at("tar -x -C") < at("install-bundle.sh probe"));
    assert!(at("install-bundle.sh probe") < at("--payload"));
    assert!(at("--payload") < at("box.sh secrets"));
    assert!(
        ran[at("tar -x -C")].contains("~/.kitchen-setup/tool-bundle"),
        "a manifest of a Launch before goes"
    );
    assert!(
        text.contains(&format!(
            "The tool bundle {RELEASE} for linux-amd64 (sha256 {}): read from the store and checked.",
            &digest[..12]
        )),
        "{text}"
    );
    assert!(text.contains("Sent to the Box:"), "{text}");
    drop(processes);

    // The next Launch: the Box holds it, so only the manifest goes, and the cache answers.
    let processes = sc(&format!("tool-bundle: arch amd64\ntool-bundle: holds {digest}\n"), "");
    let job = launch(&app).await?;
    let text = log_since(&job).await?;
    assert_eq!(job.state, JobState::Done, "{:?} {text}", job.failure);
    assert!(
        commands(&processes)
            .iter()
            .all(|command| !command.contains("--payload"))
    );
    assert!(
        commands(&processes)
            .iter()
            .any(|command| command.contains("install-bundle.sh receive"))
    );
    assert!(text.contains("checked, from the Kitchen's cache"), "{text}");
    assert!(
        text.contains("The Box holds this bundle already: only its manifest was sent."),
        "{text}"
    );
    drop(processes);

    // A payload that does not arrive whole stops the Launch before the Box's setup, by release.
    let processes = sc(
        "tool-bundle: arch amd64\n",
        process::result()
            .output("install-bundle: the tool bundle arrived with sha256 0: the bytes changed in transit\n")
            .exit_code(1),
    );
    let job = launch(&app).await?;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(
        job.failure.as_deref(),
        Some(
            format!(
                "The tool bundle {RELEASE} for linux-amd64 did not reach the Box intact. The Box keeps the tools \
                 it had; launching again sends it again."
            )
            .as_str()
        )
    );
    assert!(
        commands(&processes)
            .iter()
            .all(|command| !command.contains("box.sh secrets"))
    );
    assert!(log_since(&job).await?.contains("the bytes changed in transit"));
    drop(store);

    Ok(())
}

#[test]
fn a_store_is_a_directory_or_a_github_release() {
    assert_eq!(
        BundleStore::parse("file:///srv/bundles"),
        Ok(BundleStore::Directory("/srv/bundles".into()))
    );
    assert_eq!(
        BundleStore::parse("gh:moyn-dev/sandcastle-incus@v0.70.0"),
        Ok(BundleStore::GitHubRelease {
            repository: "moyn-dev/sandcastle-incus".to_owned(),
            tag: "v0.70.0".to_owned(),
        })
    );
    for wrong in ["bundles", "gh:moyn-dev@v1", "gh:a/b/c@v1", "gh:a/b@latest", "gh:a/b"] {
        assert!(BundleStore::parse(wrong).is_err(), "{wrong}");
    }
}

/// The bundles as a GitHub release `acme/tools@<RELEASE>` holds them.
fn from_github(store: &Store) -> ToolBundles {
    ToolBundles {
        store: BundleStore::GitHubRelease {
            repository: "acme/tools".to_owned(),
            tag: RELEASE.to_owned(),
        },
        ..store.bundles()
    }
}

/// GitHub serving the store's files as the release's assets, from its public download URL, with
/// `payload` in place of each payload when given.
fn github_serves(store: &Store, payload: Option<Vec<u8>>) -> client::HttpFake {
    let mut http = client::fake().prevent_stray_requests();
    for entry in fs::read_dir(store.release_dir()).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let body = match &payload {
            Some(bytes) if file.ends_with(".tar.zst") => bytes.clone(),
            _ => fs::read(&path).unwrap(),
        };
        http = http.with(
            &format!("github.com/acme/tools/releases/download/{RELEASE}/{file}"),
            client::response().body(body),
        );
    }
    http.with("github.com/acme/tools/releases/download/*", 404)
}

#[laravel::test]
async fn a_bundle_is_read_from_a_github_release_once(_app: Application) -> laravel::Result<()> {
    let store = Store::new("github");
    let http = github_serves(&store, None);
    let bundles = from_github(&store);

    let first = bundles.bundle(LinuxArch::Amd64).await.expect("a bundle");
    assert!(first.fetched);
    assert_eq!(fs::read(&first.payload)?, payload());
    http.assert_sent_count(3);

    let second = bundles.bundle(LinuxArch::Amd64).await.expect("a bundle from the cache");
    assert!(!second.fetched);
    http.assert_sent_count(3);

    Ok(())
}

#[laravel::test]
async fn a_github_release_without_the_bundle_is_missing(_app: Application) -> laravel::Result<()> {
    let store = Store::new("github-missing");
    let _http = github_serves(&store, None);
    let bundles = from_github(&store);
    let refused = bundles.bundle(LinuxArch::Arm64).await.expect_err("no arm64 asset");
    assert!(
        matches!(refused, Refused::Missing { ref store, .. } if store == "gh:acme/tools@v9.8.7"),
        "{refused}"
    );
    assert_eq!(
        fs::read_dir(store.dir.join("cache/manifests").join(RELEASE))?.count(),
        0
    );

    Ok(())
}

#[laravel::test]
async fn a_tampered_github_asset_is_refused_and_not_cached(_app: Application) -> laravel::Result<()> {
    let store = Store::new("github-tampered");
    let mut tampered = payload();
    tampered[7] ^= 1;
    let _http = github_serves(&store, Some(tampered));
    let bundles = from_github(&store);
    let refused = bundles.bundle(LinuxArch::Amd64).await.expect_err("a changed payload");
    assert!(matches!(refused, Refused::Payload { .. }), "{refused}");
    assert!(!store.cached_payload().exists());

    Ok(())
}

#[laravel::test]
async fn a_github_store_must_name_the_release_it_holds(_app: Application) -> laravel::Result<()> {
    let settings = app::config::launch::Launch {
        tool_bundle_store: Some("gh:acme/tools@v1.0.0".to_owned()),
        tool_bundle_release: Some(RELEASE.to_owned()),
        tool_bundle_allowed_signers: Some("/etc/signers".to_owned()),
        ..laravel::config().section::<app::config::launch::Launch>().clone()
    };
    let refused = ToolBundles::configured(&settings).expect_err("another tag");
    assert!(refused.contains("the GitHub release v1.0.0"), "{refused}");

    Ok(())
}
