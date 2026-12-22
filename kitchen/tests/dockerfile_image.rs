//! A Launch whose repository has `[image]` on its default branch (#472, MVP-B): the Box boots the
//! verified Dockerfile image of the build key, built once in a throwaway builder Box. GitHub is a
//! fake with real Git object IDs; `sc` is a fake Launch Project.

mod support;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use app::actions::launch::{LaunchTarget, box_name};
use app::jobs::{AwaitDockerfileImage, LaunchBox, RebuildDockerfileImage};
use app::models::{BoxRecord, Job, JobKind, JobLine, JobState};
use laravel::auth::social::Token;
use laravel::cache;
use laravel::http::client::{self, Request};
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::prelude::*;
use laravel::{crypt, queue};
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use serde_json::{Value, json};
use support::github_app::*;

const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const FINGERPRINT: &str = "f00dfeedf00dfeedf00dfeedf00dfeedf00dfeedf00dfeedf00dfeedf00dfeed";
const REPO_API: &str = "https://api.github.com/repos/moyn-dev/kitchen";

fn live_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_PROXY_URL", "https://proxy.example.dev"),
            ("KITCHEN_PROXY_API_KEY", "proxy-key-12345678"),
        ])
        .create()
}

fn sha1(kind: &str, content: &[u8]) -> String {
    let mut object = format!("{kind} {}\0", content.len()).into_bytes();
    object.extend_from_slice(content);
    digest(&SHA1_FOR_LEGACY_USE_ONLY, &object)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

enum Object {
    Blob(Vec<u8>),
    Tree(Vec<(String, String, String)>),
    Commit(String),
}

type File = (&'static str, &'static str, &'static [u8]);

/// The Git database of moyn-dev/kitchen: one commit on `main`.
struct Git {
    objects: HashMap<String, Object>,
    main: String,
}

impl Git {
    fn of(files: &[File]) -> Self {
        let mut git = Self {
            objects: HashMap::new(),
            main: String::new(),
        };
        let root = git.tree(files, "");
        let commit = sha1("commit", format!("tree {root}\n\nfake\n").as_bytes());
        git.objects.insert(commit.clone(), Object::Commit(root));
        git.main = commit;
        git
    }

    fn tree(&mut self, files: &[File], prefix: &str) -> String {
        let mut entries: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut directories: BTreeMap<String, Vec<File>> = BTreeMap::new();
        for &(path, mode, bytes) in files {
            let Some(rest) = path.strip_prefix(prefix) else {
                continue;
            };
            match rest.split_once('/') {
                Some((directory, _)) => directories
                    .entry(directory.to_owned())
                    .or_default()
                    .push((path, mode, bytes)),
                None => {
                    let id = sha1("blob", bytes);
                    self.objects.insert(id.clone(), Object::Blob(bytes.to_vec()));
                    entries.insert(rest.to_owned(), (mode.to_owned(), id));
                }
            }
        }
        for (directory, inside) in directories {
            let id = self.tree(&inside, &format!("{prefix}{directory}/"));
            entries.insert(format!("{directory}/"), ("40000".to_owned(), id));
        }
        let entries: Vec<(String, String, String)> = entries
            .into_iter()
            .map(|(name, (mode, id))| (mode, name.trim_end_matches('/').to_owned(), id))
            .collect();
        let mut object = Vec::new();
        for (mode, name, id) in &entries {
            object.extend_from_slice(format!("{mode} {name}\0").as_bytes());
            object.extend((0..20).map(|at| u8::from_str_radix(&id[at * 2..at * 2 + 2], 16).unwrap()));
        }
        let id = sha1("tree", &object);
        self.objects.insert(id.clone(), Object::Tree(entries));
        id
    }

    fn answer(&self, request: &Request) -> client::FakeResponse {
        let path = request.url().strip_prefix(REPO_API).unwrap_or("?");
        let not_found = || client::response().status(404).json(json!({"message": "Not Found"}));
        if path == "/git/ref/heads/main" {
            return client::response().json(json!({"object": {"sha": self.main, "type": "commit"}}));
        }
        let Some((kind, id)) = path.strip_prefix("/git/").and_then(|rest| rest.split_once('/')) else {
            return not_found();
        };
        match (kind, self.objects.get(id)) {
            ("commits", Some(Object::Commit(tree))) => {
                client::response().json(json!({"sha": id, "tree": {"sha": tree}}))
            }
            ("trees", Some(Object::Tree(entries))) => {
                let tree: Vec<Value> = entries
                    .iter()
                    .map(|(mode, name, sha)| match self.objects.get(sha) {
                        Some(Object::Blob(bytes)) => {
                            json!({"path": name, "mode": mode, "type": "blob", "sha": sha, "size": bytes.len()})
                        }
                        _ => json!({"path": name, "mode": "040000", "type": "tree", "sha": sha}),
                    })
                    .collect();
                client::response().json(json!({"sha": id, "tree": tree, "truncated": false}))
            }
            ("blobs", Some(Object::Blob(bytes))) => client::response()
                .header("content-type", "application/vnd.github.raw")
                .body(bytes.clone()),
            _ => not_found(),
        }
    }
}

const SETUP: &[u8] = b"[image]\ndockerfile = \".kitchen/Dockerfile\"\nfiles = [\"packages.txt\", \"notes.md\"]\n";
const RECIPE: &[u8] = b"FROM sandcastle/kitchen-base:1\nCOPY . /tmp/ctx/\nRUN apt-get install -y hello\n";
const NOTES: &[u8] = b"# notes\n";
const SENTINEL: &[u8] = b"never sent\n";

fn opted_in() -> Vec<File> {
    vec![
        ("kitchen-setup.toml", "100644", SETUP),
        (".kitchen/Dockerfile", "100644", RECIPE),
        (".kitchen/packages.txt", "100644", b"hello\n"),
        (".kitchen/notes.md", "100644", NOTES),
        (".kitchen/sentinel.txt", "100644", SENTINEL),
    ]
}

/// GitHub: the repository, the App's mint, no issue branch, the default branch's file and its
/// Git objects.
fn github(files: &[File]) -> client::HttpFake {
    let git = Arc::new(Git::of(files));
    let setup = files
        .iter()
        .find(|(path, _, _)| *path == "kitchen-setup.toml")
        .map(|(_, _, bytes)| String::from_utf8(bytes.to_vec()).unwrap());
    let mut repository = a_writer();
    repository["default_branch"] = json!("main");
    let fake = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", repository)
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404);
    let fake = match setup {
        Some(text) => fake.with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            client::response().body(text),
        ),
        None => fake.with("api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml", 404),
    };
    fake.with(
        "api.github.com/repos/moyn-dev/kitchen/git/*",
        move |request: &Request| git.answer(request),
    )
    .prevent_stray_requests()
}

/// The Launch Project as the fake `sc` keeps it.
#[derive(Default)]
struct Project {
    machines: Vec<String>,
    aliases: Vec<(String, String)>,
    /// What the builder's build script exits with.
    build_exit: i32,
    /// How many lines `docker build` prints on the builder.
    build_lines: usize,
    /// Machines `sc ls` says were created long ago; every other one was created now.
    old: Vec<String>,
    /// The fingerprint `sc image import` answers, `FINGERPRINT` when `None`.
    import_fingerprint: Option<String>,
    /// What the verifier's checks exit with.
    verify_exit: i32,
    /// The `result.json` `sc image build remote` writes; a build that worked when `None`.
    remote_result: Option<Value>,
    /// Whether `sc image build remote` runs out of time.
    remote_timed_out: bool,
}

type Shared = Arc<Mutex<Project>>;

fn argument(invocation: &Invocation, at: usize) -> String {
    invocation.arguments()[at].to_string_lossy().into_owned()
}

fn machine_of(path: &str) -> String {
    path.rsplit('/').next().unwrap().to_owned()
}

fn sc(project: &Shared) -> ProcessFake {
    let listed = project.clone();
    let created = project.clone();
    let deleted = project.clone();
    let aliased = project.clone();
    let moved = project.clone();
    let built = project.clone();
    let imports = project.clone();
    let verified = project.clone();
    let removed = project.clone();
    let unaliased = project.clone();
    let remote = project.clone();
    let packaged = json!({"metadata": "m", "rootfs": "r", "sha256": "abc", "fingerprint": "pkg",
        "architecture": "x86_64", "contract_version": 1});
    let filtered = json!({"kept": ["Dockerfile", "packages.txt"], "ignored": ["notes.md"],
        "recipe_visible_to_copy": true});

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let project = listed.lock().unwrap();
            let now = laravel::time::Timestamp::from(laravel::now()).to_string();
            let entries: Vec<Value> = project
                .machines
                .iter()
                .map(|name| {
                    let created = if project.old.contains(name) {
                        "2026-01-01T00:00:00Z"
                    } else {
                        &now
                    };
                    json!({"name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5",
                        "createdAt": created})
                })
                .collect();
            process::result().output(json!({"listings": [{"path": PROJECT, "entries": entries}]}).to_string())
        })
        .with("sc image alias list *", move |_: &Invocation| {
            let aliases: Vec<Value> = aliased
                .lock()
                .unwrap()
                .aliases
                .iter()
                .map(|(name, fingerprint)| json!({"name": name, "fingerprint": fingerprint, "description": ""}))
                .collect();
            process::result().output(Value::from(aliases).to_string())
        })
        .with("sc image alias set *", move |invocation: &Invocation| {
            let (alias, fingerprint) = (argument(invocation, 3), argument(invocation, 4));
            let mut project = moved.lock().unwrap();
            project.aliases.retain(|(name, _)| *name != alias);
            project.aliases.push((alias, fingerprint));
            process::result()
        })
        .with(
            "sc image build filter *",
            process::result().output(filtered.to_string()),
        )
        .with("sc image import *", move |invocation: &Invocation| {
            let mut project = imports.lock().unwrap();
            let alias = argument(invocation, 4);
            let fingerprint = project.import_fingerprint.clone().unwrap_or(FINGERPRINT.to_owned());
            project.aliases.retain(|(name, _)| *name != alias);
            project.aliases.push((alias.clone(), fingerprint.clone()));
            process::result().output(json!({"fingerprint": fingerprint, "alias": alias, "reused": false}).to_string())
        })
        .with("sc image alias rm *", move |invocation: &Invocation| {
            let alias = argument(invocation, 3);
            unaliased.lock().unwrap().aliases.retain(|(name, _)| *name != alias);
            process::result()
        })
        .with("sc image rm *", move |invocation: &Invocation| {
            let mut project = removed.lock().unwrap();
            let alias = argument(invocation, 2);
            let gone = project
                .aliases
                .iter()
                .find(|(name, _)| *name == alias)
                .map(|(_, fp)| fp.clone());
            project.aliases.retain(|(_, fp)| Some(fp) != gone.as_ref());
            process::result()
        })
        .with("bash -o pipefail *", process::result().output(packaged.to_string()))
        .with("sc image build remote *", move |invocation: &Invocation| {
            let project = remote.lock().unwrap();
            if project.remote_timed_out {
                return process::result().output("-- service: submitted\n").timed_out();
            }
            let out = invocation
                .arguments()
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .skip_while(|argument| argument != "--out")
                .nth(1)
                .expect("--out");
            std::fs::create_dir_all(&out).unwrap();
            let result = project.remote_result.clone().unwrap_or_else(|| {
                json!({"ok": true, "job_id": "bj-1", "fingerprint": FINGERPRINT.to_uppercase(), "sha256": "abc",
                    "architecture": "x86_64", "contract_version": 1, "phases": [
                        {"phase": "builder", "seconds": 4}, {"phase": "context", "seconds": 0},
                        {"phase": "build", "seconds": 95}, {"phase": "package", "seconds": 30}]})
            });
            std::fs::write(format!("{out}/result.json"), result.to_string()).unwrap();
            let ok = result["ok"] == json!(true);
            if ok {
                std::fs::write(format!("{out}/metadata.tar"), "m").unwrap();
                std::fs::write(format!("{out}/rootfs.tar.zst"), "r").unwrap();
            }
            process::result()
                .output("-- service: submitted\n#1 RUN step 1\n-- built\n")
                .exit_code(if ok { 0 } else { 1 })
        })
        .with("sc image build service cancel *", "")
        .with("sc create *", move |invocation: &Invocation| {
            created
                .lock()
                .unwrap()
                .machines
                .push(machine_of(&argument(invocation, 1)));
            process::result().output("Machine created.\n")
        })
        .with("sc delete *", move |invocation: &Invocation| {
            let name = machine_of(&argument(invocation, 1));
            deleted.lock().unwrap().machines.retain(|machine| *machine != name);
            process::result()
        })
        .with("sc connect -q * -- true", "")
        .with("sc connect -q */kb-* -- *rm -rf*", "")
        .with("sc connect -q */kb-* -- *set -u*", move |_: &Invocation| {
            let project = built.lock().unwrap();
            let docker: String = (1..=project.build_lines)
                .map(|n| format!("#{n} RUN step {n}\n"))
                .collect();
            process::result()
                .output(format!("-- base: docker build\n{docker}-- built\n"))
                .exit_code(project.build_exit)
        })
        .with("sc connect -q */kv-* -- *set -u*", move |_: &Invocation| {
            let exit = verified.lock().unwrap().verify_exit;
            process::result()
                .output("verified: systemd, cloud-init done, ubuntu with sudo\n")
                .exit_code(exit)
        })
        .with("sc connect -q * tar -x -C *", "")
        .with("sc connect -q *box.sh secrets*", box_output())
        .prevent_stray_processes()
}

fn box_output() -> String {
    "-- packages: apt\n   already 0s\n== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\n\
     Thread path: /threads/abc\n== 5. pairing\nPairing id: pair-123\n\
     Pairing URL: http://0.0.0.0:3773/pair#token=ghu_PairingToken1234567890\n\
     App link: t3code://pair?token=ghu_PairingToken1234567890\n"
        .to_owned()
}

fn ran(processes: &ProcessFake, part: &str) -> Vec<String> {
    processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .filter(|command| command.contains(part))
        .collect()
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

async fn recorded_launch() -> laravel::Result<Job> {
    installed(granted()).await?;
    let user = app::models::User::factory().create().await?;
    let target = LaunchTarget::issue("moyn-dev/kitchen".parse()?, 7);
    let name = box_name("bob", &target)?;
    create!(BoxRecord {
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
    })
    .await?;

    create!(Job {
        kind: JobKind::Launch,
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await
}

fn encrypted_token() -> laravel::Result<String> {
    crypt::encrypt(Token {
        access: "ghu_LauncherToken1234567890".to_owned(),
        refresh: None,
        expires_at: Some(laravel::time::Timestamp::from_second(4_000_000_000)?),
        scopes: Vec::new(),
    })
}

fn launch_box(job: &Job) -> laravel::Result<LaunchBox> {
    Ok(LaunchBox {
        job: job.clone(),
        token: encrypted_token()?,
        thread: None,
        link_to_hub: None,
        update_t3: None,
    })
}

/// Runs a Launch the way the Kitchen's workers would: the Launch, the build job it starts on the
/// queue `bakes`, and its polls, until it queues nothing more. A job that ended does nothing when
/// it runs again, so each round runs every job queued so far.
async fn launched(app: &Application, queue: &queue::QueueFake, job: &Job) -> laravel::Result<()> {
    app.job(launch_box(job)?).await.assert_succeeded();
    drain(app, queue).await
}

/// Runs every build job and poll queued so far, and those they queue, until none is queued.
async fn drain(app: &Application, queue: &queue::QueueFake) -> laravel::Result<()> {
    let mut polls = 0;
    loop {
        for pushed in queue.pushed::<RebuildDockerfileImage>() {
            let build = pushed.job();
            if !unfinished(&build.job).await? {
                continue;
            }
            app.job(RebuildDockerfileImage {
                job: build.job.clone(),
                token: build.token.clone(),
            })
            .await
            .assert_succeeded();
        }
        let pushed = queue.pushed::<AwaitDockerfileImage>();
        if pushed.len() == polls {
            return Ok(());
        }
        for poll in &pushed[polls..] {
            let poll = poll.job();
            if !unfinished(&poll.job).await? {
                continue;
            }
            app.job(AwaitDockerfileImage {
                job: poll.job.clone(),
                token: poll.token.clone(),
                thread: poll.thread.clone(),
                link_to_hub: poll.link_to_hub,
                waiting: poll.waiting.clone(),
            })
            .await
            .assert_succeeded();
        }
        polls = pushed.len();
    }
}

/// Whether the job is still there and has not ended: a queued job of one that ended or was
/// forgotten would do nothing.
async fn unfinished(job: &Job) -> laravel::Result<bool> {
    Ok(Job::find(job.id).await?.is_some_and(|job| job.state.is_unfinished()))
}

/// The cache alias and the build key a first Launch logged.
fn alias_and_key(log: &str) -> (String, String) {
    let at = log.find(": miss, kitchen-dockerfile-").expect("a miss in the log") + ": miss, ".len();
    let alias = log[at..at + "kitchen-dockerfile-".len() + 32].to_owned();
    let key = log
        .split("build key ")
        .nth(1)
        .and_then(|rest| rest.get(..64))
        .expect("the key in the log")
        .to_owned();

    (alias, key)
}

async fn forget_the_launch() -> laravel::Result<()> {
    BoxRecord::query().delete().await?;
    Job::query().delete().await?;
    JobLine::query().delete().await?;
    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_miss_builds_verifies_and_aliases_the_image_and_the_box_boots_it(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let http = github(&opted_in());
    let project = Shared::default();
    let processes = sc(&project);
    let job = recorded_launch().await?;

    launched(&app, &queue, &job).await?;

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    let builders = ran(&processes, "sc create /sc/acme/boxes/kb-");
    assert_eq!(builders.len(), 1, "{log}");
    assert!(
        builders[0].ends_with("--image kitchen-box-latest --port 3773 --nesting"),
        "{builders:?}"
    );
    let verifiers = ran(&processes, "sc create /sc/acme/boxes/kv-");
    assert_eq!(verifiers.len(), 1);
    assert!(
        verifiers[0].contains(&format!("--image {FINGERPRINT} ")),
        "{verifiers:?}"
    );
    assert_eq!(
        ran(&processes, &format!("sc create {PROJECT}/{BOX}")),
        [format!(
            "sc create {PROJECT}/{BOX} --image {FINGERPRINT} --port 3773 --nesting --kvm"
        )]
    );
    // The alias is set only after the verifier answered, and the throwaway Boxes are gone.
    let commands: Vec<String> = processes.ran().iter().map(|p| p.command().to_owned()).collect();
    let verified = commands
        .iter()
        .position(|c| c.contains("/kv-") && c.contains("set -u"))
        .unwrap();
    let aliased = commands
        .iter()
        .position(|c| c.starts_with("sc image alias set kitchen-dockerfile-"))
        .unwrap();
    assert!(verified < aliased);
    assert_eq!(project.lock().unwrap().machines, [BOX.to_owned()]);
    assert_eq!(ran(&processes, "sc delete ").len(), 2, "{commands:#?}");
    // The import names a candidate alias; only the verified image gets the key's alias.
    assert!(ran(&processes, "sc image import ")[0].contains("--alias kitchen-dockerfile-candidate-"));
    assert!(ran(&processes, "sc image import ")[0].contains("--project boxes"));
    // The candidate alias goes once the key's alias names the image: the image keeps one alias.
    let unaliased = commands
        .iter()
        .position(|c| c.starts_with("sc image alias rm kitchen-dockerfile-candidate-"))
        .expect("the candidate alias removed");
    assert!(aliased < unaliased);
    let (alias, _) = alias_and_key(&log);
    assert_eq!(project.lock().unwrap().aliases, [(alias, FINGERPRINT.to_owned())]);

    for line in [
        "Dockerfile image: .kitchen/Dockerfile from refs/heads/main at ",
        "recipe sha256 ",
        "build key ",
        "verified: systemd",
        "Dockerfile image: build done, ",
    ] {
        assert!(log.contains(line), "{line} in {log}");
    }
    http.assert_sent(|request| request.url().ends_with("/git/ref/heads/main"));
    http.assert_not_sent(|request| request.url().ends_with(&sha1("blob", SENTINEL)));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn the_builder_gets_the_base_and_the_kept_files_and_no_secret(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let mut files = opted_in();
    files.push((".kitchen/.dockerignore", "100644", b"*.md\n"));
    let http = github(&files);
    let project = Shared::default();
    let processes = sc(&project);
    let job = recorded_launch().await?;

    launched(&app, &queue, &job).await?;

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    assert!(log.contains("leaves out notes.md"), "{log}");
    let filter = processes
        .ran()
        .into_iter()
        .find(|process| process.command().starts_with("sc image build filter"))
        .expect("the ignore rules applied by sc");
    let input: Value = serde_json::from_slice(filter.input().unwrap_or_default())?;
    assert_eq!(
        input,
        json!({"recipe": "Dockerfile", "paths": ["Dockerfile", "packages.txt", "notes.md"], "ignore_rules": "*.md\n"})
    );

    let sent = processes
        .ran()
        .into_iter()
        .find(|process| process.command().contains("/kb-") && process.command().contains("rm -rf"))
        .expect("the context sent to the builder");
    let mut names = Vec::new();
    let mut archive = tar::Archive::new(sent.input().unwrap_or_default());
    for entry in archive.entries()? {
        let entry = entry?;
        names.push((entry.path()?.to_string_lossy().into_owned(), entry.header().mode()?));
    }
    for name in [
        "base/Dockerfile",
        "base/upstream",
        "recipe/Dockerfile",
        "context/Dockerfile",
        "context/packages.txt",
    ] {
        assert!(names.contains(&(name.to_owned(), 0o644)), "{name} in {names:?}");
    }
    assert!(names.iter().any(|(name, _)| name == "base/bootstrap.sh"), "{names:?}");
    assert!(
        !names
            .iter()
            .any(|(name, _)| name.contains("notes.md") || name.contains("sentinel") || name.contains(".git")),
        "{names:?}"
    );
    // A file the rules leave out is not even read.
    http.assert_not_sent(|request| request.url().ends_with(&sha1("blob", NOTES)));

    // Nothing of the Launch's secrets reaches a builder, a verifier or the packaging.
    let mut checked = 0;
    for process in processes.ran() {
        let command = process.command().to_owned();
        if !(command.contains("/kb-")
            || command.contains("/kv-")
            || command.starts_with("bash ")
            || command.starts_with("sc image"))
        {
            continue;
        }
        checked += 1;
        let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        for secret in ["ghs_", "ghu_", "ghr_", "proxy-key-12345678", "GH_TOKEN", "GH_RENEWAL"] {
            assert!(
                !command.contains(secret) && !stdin.contains(secret),
                "{secret} in {command}"
            );
        }
        assert!(!process.inherits_env(), "{command}");
        for name in ["GH_TOKEN", "APP_KEY", "KITCHEN_PROXY_API_KEY", "GITHUB_CLIENT_SECRET"] {
            assert!(process.env(name).is_none(), "{name} in {command}");
        }
    }
    assert!(checked >= 8, "{checked}");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_hit_creates_no_builder(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let first = sc(&Shared::default());
    let job = recorded_launch().await?;
    launched(&app, &queue, &job).await?;
    let (alias, _) = alias_and_key(&stored_log().await?);
    drop(first);
    forget_the_launch().await?;

    let project = Shared::new(Mutex::new(Project {
        aliases: vec![(alias.clone(), FINGERPRINT.to_owned())],
        ..Project::default()
    }));
    let processes = sc(&project);
    let job = recorded_launch().await?;
    launched(&app, &queue, &job).await?;

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    assert!(
        log.contains(&format!("Dockerfile image: hit, {alias} is {FINGERPRINT}")),
        "{log}"
    );
    assert!(ran(&processes, "/kb-").is_empty());
    assert!(ran(&processes, "/kv-").is_empty());
    assert!(ran(&processes, "sc image import").is_empty());
    assert_eq!(
        ran(&processes, "sc create "),
        [format!(
            "sc create {PROJECT}/{BOX} --image {FINGERPRINT} --port 3773 --nesting --kvm"
        )]
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_failed_build_stops_the_launch_names_the_phase_and_cleans_up(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let project = Shared::new(Mutex::new(Project {
        build_exit: 14,
        ..Project::default()
    }));
    let processes = sc(&project);
    let job = recorded_launch().await?;

    launched(&app, &queue, &job).await?;

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(failure.contains("in its build phase"), "{failure}");
    assert!(
        failure.contains("does not derive from sandcastle/kitchen-base:1"),
        "{failure}"
    );
    assert!(failure.contains("does not fall back"), "{failure}");
    assert!(ran(&processes, &format!("sc create {PROJECT}/{BOX}")).is_empty());
    assert!(ran(&processes, "sc image import").is_empty());
    assert!(ran(&processes, "sc image alias set").is_empty());
    assert!(project.lock().unwrap().machines.is_empty());
    assert_eq!(ran(&processes, "sc delete ").len(), 1);

    Ok(())
}

/// A second Launch of moyn-dev/kitchen, of issue 8, by another person.
async fn second_launch() -> laravel::Result<Job> {
    let user = app::models::User::factory().create().await?;
    let target = LaunchTarget::issue("moyn-dev/kitchen".parse()?, 8);
    let name = box_name("bob", &target)?;
    create!(BoxRecord {
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 8_u64,
        branch: "issues/8",
        launched_at: laravel::now(),
    })
    .await?;

    create!(Job {
        kind: JobKind::Launch,
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await
}

async fn log_of(job: &Job) -> laravel::Result<String> {
    let lines = JobLine::query()
        .filter(JobLine::job_id.eq(job.id))
        .order_by(JobLine::id.asc())
        .get()
        .await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

#[laravel::test(app = live_app)]
async fn two_launches_that_miss_wait_for_one_build_without_holding_a_worker(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let project = Shared::default();
    let processes = sc(&project);
    let first = recorded_launch().await?;
    let second = second_launch().await?;

    // The first Launch misses, starts the build job and returns its worker: nothing is built yet.
    app.job(launch_box(&first)?).await.assert_succeeded();
    let waiting = Job::find_or_fail(first.id).await?;
    assert_eq!(waiting.state, JobState::Running);
    let build = Job::first_where(Job::kind.eq(JobKind::Build))
        .await?
        .expect("the build's job");
    assert_eq!(waiting.waits_for, Some(build.id));
    assert_eq!(build.state, JobState::Queued);
    assert!(ran(&processes, "/kb-").is_empty(), "the Launch built in its worker");
    queue.assert_pushed_times::<RebuildDockerfileImage>(1);
    queue.assert_pushed_where::<RebuildDockerfileImage>(|pushed| pushed.queue() == "bakes");
    queue.assert_pushed_where::<AwaitDockerfileImage>(|pushed| {
        pushed.job().waiting.build == build.id && pushed.delay().as_secs() > 0
    });

    // The second Launch of the same key joins that build.
    app.job(launch_box(&second)?).await.assert_succeeded();
    assert_eq!(Job::find_or_fail(second.id).await?.waits_for, Some(build.id));
    queue.assert_pushed_times::<RebuildDockerfileImage>(1);
    assert!(log_of(&second).await?.contains(&format!(
        "build job {} builds this repository's image already; this Launch waits for it",
        build.id
    )));

    // A poll before the build ran keeps waiting and queues the next one.
    let polls = queue.pushed::<AwaitDockerfileImage>().len();
    let poll = queue.pushed::<AwaitDockerfileImage>()[0].job().waiting.clone();
    app.job(AwaitDockerfileImage {
        job: first.clone(),
        token: encrypted_token()?,
        thread: None,
        link_to_hub: None,
        waiting: poll,
    })
    .await
    .assert_succeeded();
    assert_eq!(queue.pushed::<AwaitDockerfileImage>().len(), polls + 1);
    assert_eq!(Job::find_or_fail(first.id).await?.state, JobState::Running);

    drain(&app, &queue).await?;

    assert_eq!(ran(&processes, "sc create /sc/acme/boxes/kb-").len(), 1, "one build");
    for job in [&first, &second] {
        let job = Job::find_or_fail(job.id).await?;
        let log = log_of(&job).await?;
        assert_eq!(job.state, JobState::Done, "{log}");
        assert_eq!(job.waits_for, None);
        // The build's phases reach each Launch's log.
        for line in [
            "Dockerfile image: build done, ",
            "verified: systemd",
            "is done; the Launch goes on",
        ] {
            assert!(log.contains(line), "{line} in {log}");
        }
        assert!(log.contains("Dockerfile image: hit, "), "{log}");
        assert!(!log.contains("interrupted"), "{log}");
        let record = BoxRecord::first_where(BoxRecord::machine.eq(&job.machine))
            .await?
            .unwrap();
        assert_eq!(record.dockerfile_fingerprint.as_deref(), Some(FINGERPRINT));
    }
    assert_eq!(
        ran(
            &processes,
            &format!("--image {FINGERPRINT} --port 3773 --nesting --kvm")
        )
        .len(),
        2
    );
    assert_eq!(Job::find_or_fail(build.id).await?.state, JobState::Done);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_build_that_finds_its_keys_lock_held_waits_and_takes_the_other_builds_image(
    app: Application,
) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let first = sc(&Shared::default());
    let job = recorded_launch().await?;
    launched(&app, &queue, &job).await?;
    let (alias, key) = alias_and_key(&stored_log().await?);
    drop(first);
    forget_the_launch().await?;

    // Another build holds the key's lock and sets the alias while this one waits.
    let project = Shared::default();
    let processes = sc(&project);
    let lock = cache::store("database")?.lock(&format!("kitchen-dockerfile:{}", &key[..12]), 60.seconds());
    assert!(lock.acquire().await?);
    let job = recorded_launch().await?;
    app.job(launch_box(&job)?).await.assert_succeeded();
    let pushed = queue.pushed::<RebuildDockerfileImage>();
    let build = pushed.last().unwrap().job();
    let build = RebuildDockerfileImage {
        job: build.job.clone(),
        token: build.token.clone(),
    };
    let other = async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        project
            .lock()
            .unwrap()
            .aliases
            .push((alias.clone(), FINGERPRINT.to_owned()));
        lock.release().await
    };
    let (built, released) = tokio::join!(app.job(build), other);
    built.assert_succeeded();
    assert!(released?);
    drain(&app, &queue).await?;

    let log = log_of(&job).await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    assert!(log.contains("hit, built by another build"), "{log}");
    assert!(ran(&processes, "/kb-").is_empty(), "{log}");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_build_interrupted_by_a_restart_releases_the_lock_it_held_and_builds_again(
    app: Application,
) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let project = Shared::default();
    let processes = sc(&project);
    let job = recorded_launch().await?;
    app.job(launch_box(&job)?).await.assert_succeeded();
    let pushed = queue.pushed::<RebuildDockerfileImage>();
    let queued = pushed[0].job();
    let build = queued.job.clone();

    // The killed attempt: it began, took the key's lock, noted its owner, and left a builder.
    app::actions::jobs::begin(&build).await?;
    let key = log_of(&job)
        .await?
        .split("build key ")
        .nth(1)
        .and_then(|rest| rest.get(..64))
        .expect("the key")
        .to_owned();
    let store = cache::store("database")?;
    let lock = store.lock(&format!("kitchen-dockerfile:{}", &key[..12]), 40.minutes());
    assert!(lock.acquire().await?);
    store
        .put(
            &format!("kitchen-dockerfile-holder:{}", build.id),
            json!({"lock": lock.name(), "owner": lock.owner()}),
            45.minutes(),
        )
        .await?;
    project.lock().unwrap().machines.push(format!("kb-{}", &key[..12]));

    app.job(RebuildDockerfileImage {
        job: build.clone(),
        token: queued.token.clone(),
    })
    .await
    .assert_succeeded();
    drain(&app, &queue).await?;

    let build_log = log_of(&build).await?;
    assert_eq!(Job::find_or_fail(build.id).await?.state, JobState::Done, "{build_log}");
    assert!(build_log.contains("interrupted during this build"), "{build_log}");
    assert!(
        build_log.contains(&format!("released kitchen-dockerfile:{}", &key[..12])),
        "{build_log}"
    );
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    // The leftover builder went before the new one was created.
    assert_eq!(ran(&processes, &format!("sc delete {PROJECT}/kb-")).len(), 2);
    assert_eq!(project.lock().unwrap().machines, [BOX.to_owned()]);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_launch_whose_build_fails_fails_with_the_builds_sentence(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let project = Shared::new(Mutex::new(Project {
        build_exit: 13,
        ..Project::default()
    }));
    let _processes = sc(&project);
    let job = recorded_launch().await?;
    launched(&app, &queue, &job).await?;

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.waits_for, None);
    let failure = job.failure.unwrap_or_default();
    assert!(
        failure.starts_with("The Dockerfile image could not be built (build job "),
        "{failure}"
    );
    assert!(failure.contains("repository's Dockerfile failed"), "{failure}");
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX)).await?.unwrap();
    assert_eq!(record.last_launch, Some(app::models::LaunchResult::Failed));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_wait_past_its_limit_or_without_polls_ends_the_launch(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let _processes = sc(&Shared::default());
    let job = recorded_launch().await?;
    app.job(launch_box(&job)?).await.assert_succeeded();
    let mut waiting = queue.pushed::<AwaitDockerfileImage>()[0].job().waiting.clone();
    waiting.since = laravel::time::Timestamp::from(laravel::now()) - 2.hours();
    app.job(AwaitDockerfileImage {
        job: job.clone(),
        token: encrypted_token()?,
        thread: None,
        link_to_hub: None,
        waiting,
    })
    .await
    .assert_succeeded();
    let ended = Job::find_or_fail(job.id).await?;
    assert_eq!(ended.state, JobState::Failed);
    assert!(
        ended
            .failure
            .unwrap_or_default()
            .contains("was not built within 90 minutes"),
    );

    // A Launch whose polls stopped is ended by the scheduler's sweep.
    let second = second_launch().await?;
    app.job(launch_box(&second)?).await.assert_succeeded();
    assert_eq!(app::actions::launch::give_up_stalled_image_waits().await?, 0);
    let old = laravel::time::Timestamp::from(laravel::now()) - 11.minutes();
    laravel::model::update!(Job::query().filter(Job::id.eq(second.id)) { attempt_started_at: old }).await?;
    assert_eq!(app::actions::launch::give_up_stalled_image_waits().await?, 1);
    let ended = Job::find_or_fail(second.id).await?;
    assert_eq!(ended.state, JobState::Failed);
    assert!(
        ended
            .failure
            .unwrap_or_default()
            .contains("lost this Launch's wait for its Dockerfile image")
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_repository_without_image_reads_no_git_object_and_builds_nothing(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let http = github(&[("kitchen-setup.toml", "100644", b"[setup]\napt = [\"jq\"]\n")]);
    let processes = sc(&Shared::default());
    let job = recorded_launch().await?;
    // The Box's last Machine was created from a Dockerfile image; this one is not.
    laravel::model::update!(BoxRecord::query().filter(BoxRecord::machine.eq(BOX)) {
        dockerfile_alias: Some("kitchen-dockerfile-0123"),
        dockerfile_fingerprint: Some(FINGERPRINT),
    })
    .await?;

    launched(&app, &queue, &job).await?;

    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX)).await?.unwrap();
    assert_eq!(
        (record.dockerfile_alias, record.dockerfile_fingerprint),
        (None, None),
        "a stock Machine keeps no Dockerfile image on its record"
    );
    http.assert_not_sent(|request| {
        request.url().contains("/git/") && !request.url().ends_with("/git/ref/heads/issues/7")
    });
    assert!(ran(&processes, "sc image").is_empty());
    assert_eq!(
        ran(&processes, "sc create "),
        [format!(
            "sc create {PROJECT}/{BOX} --image kitchen-box-latest --port 3773 --nesting --kvm"
        )]
    );
    assert!(!stored_log().await?.contains("Dockerfile image"));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn the_log_keeps_the_end_of_a_long_build_and_all_of_a_failed_one(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let first = sc(&Shared::new(Mutex::new(Project {
        build_lines: 3_400,
        ..Project::default()
    })));
    let job = recorded_launch().await?;
    launched(&app, &queue, &job).await?;

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    assert!(log.contains("-- base: docker build\n"), "{log}");
    assert!(log.contains("docker build printed 3400 lines; the last 60:"), "{log}");
    assert!(log.contains("#3400 RUN step 3400\n"));
    assert!(log.contains("#3341 RUN step 3341\n"));
    assert!(!log.contains("#3340 RUN step 3340\n"));
    assert!(log.lines().count() < 200, "{} lines", log.lines().count());
    drop(first);
    forget_the_launch().await?;

    let _failing = sc(&Shared::new(Mutex::new(Project {
        build_lines: 3_400,
        build_exit: 13,
        ..Project::default()
    })));
    let job = recorded_launch().await?;
    launched(&app, &queue, &job).await?;

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Failed, "{log}");
    assert!(log.contains("docker build printed 3400 lines:"), "{log}");
    assert!(log.contains("#1 RUN step 1\n"));
    assert!(log.contains("#3400 RUN step 3400\n"));
    // The Launch's own log has all of the failed build's lines, copied in more than one batch.
    let own = log_of(&job).await?;
    assert!(own.contains("#1 RUN step 1\n"), "{own}");
    assert!(own.contains("#3400 RUN step 3400\n"));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_build_deletes_old_builders_of_any_key_but_not_one_whose_build_runs(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let [left, running, fresh] = ["kb-aaaaaaaaaaaa", "kb-bbbbbbbbbbbb", "kb-cccccccccccc"].map(str::to_owned);
    let verifier_left = "kv-aaaaaaaaaaaa".to_owned();
    let project = Shared::new(Mutex::new(Project {
        machines: vec![left.clone(), verifier_left.clone(), running.clone(), fresh.clone()],
        old: vec![left.clone(), verifier_left.clone(), running.clone()],
        ..Project::default()
    }));
    let processes = sc(&project);
    let lock = cache::store("database")?.lock("kitchen-dockerfile:bbbbbbbbbbbb", 60.seconds());
    assert!(lock.acquire().await?);
    let job = recorded_launch().await?;

    launched(&app, &queue, &job).await?;
    lock.release().await?;

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    let machines = project.lock().unwrap().machines.clone();
    assert!(
        !machines.contains(&left) && !machines.contains(&verifier_left),
        "{machines:?}"
    );
    assert!(
        machines.contains(&running),
        "a Box whose key's lock is held was deleted"
    );
    assert!(
        machines.contains(&fresh),
        "a Box younger than the build deadline was deleted"
    );
    assert!(
        log.contains("deleting kb-aaaaaaaaaaaa, left by a build that did not finish"),
        "{log}"
    );
    assert!(log.contains("kb-bbbbbbbbbbbb kept, a build of their key runs"), "{log}");
    // The sweep runs before this build's own builder exists.
    let commands: Vec<String> = processes.ran().iter().map(|p| p.command().to_owned()).collect();
    let swept = commands
        .iter()
        .position(|c| c.contains("delete /sc/acme/boxes/kb-aaaaaaaaaaaa"))
        .unwrap();
    let builder = commands
        .iter()
        .position(|c| c.starts_with("sc create /sc/acme/boxes/kb-"))
        .unwrap();
    assert!(swept < builder);

    Ok(())
}

/// A second Launch of the recorded Box, its record kept.
async fn launch_again() -> laravel::Result<Job> {
    Job::query().delete().await?;
    JobLine::query().delete().await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box's record");

    create!(Job {
        kind: JobKind::Launch,
        machine: BOX,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await
}

#[laravel::test(app = live_app)]
async fn an_existing_box_whose_key_moved_logs_the_drift_and_keeps_its_disk(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let first_http = github(&opted_in());
    let project = Shared::default();
    let processes = sc(&project);
    let job = recorded_launch().await?;
    launched(&app, &queue, &job).await?;
    let (alias, _) = alias_and_key(&stored_log().await?);
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX)).await?.unwrap();
    assert_eq!(record.dockerfile_alias.as_deref(), Some(alias.as_str()));
    assert_eq!(record.dockerfile_fingerprint.as_deref(), Some(FINGERPRINT));

    // The same key: the Box runs its image.
    let job = launch_again().await?;
    launched(&app, &queue, &job).await?;
    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    assert!(
        log.contains(&format!("the Box exists and runs this key's image, {FINGERPRINT}")),
        "{log}"
    );
    drop(first_http);

    // The default branch's Dockerfile changes: a new key, and the Box keeps its disk.
    let mut files = opted_in();
    files[1] = (
        ".kitchen/Dockerfile",
        "100644",
        b"FROM sandcastle/kitchen-base:1\nRUN apt-get install -y cowsay\n",
    );
    let _http = github(&files);
    let created = ran(&processes, "sc create ").len();
    let deleted = ran(&processes, "sc delete ").len();
    let job = launch_again().await?;
    launched(&app, &queue, &job).await?;

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    let drift = log
        .lines()
        .find(|line| line.starts_with("!! Dockerfile image drift: "))
        .unwrap_or_else(|| panic!("no drift line in {log}"));
    assert!(
        drift.contains(&format!("created from {alias} ({FINGERPRINT})")),
        "{drift}"
    );
    assert!(drift.contains("(not built yet)"), "{drift}");
    assert!(!drift.contains(&format!("now builds {alias}")), "{drift}");
    assert_eq!(ran(&processes, "sc create ").len(), created, "a Machine was created");
    assert_eq!(ran(&processes, "sc delete ").len(), deleted, "a Machine was deleted");
    assert!(project.lock().unwrap().machines.contains(&BOX.to_owned()));
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX)).await?.unwrap();
    assert_eq!(record.dockerfile_fingerprint.as_deref(), Some(FINGERPRINT));

    Ok(())
}

const NEW: &str = "beefcafebeefcafebeefcafebeefcafebeefcafebeefcafebeefcafebeefcafe";

/// A Kitchen admin's rebuild job of moyn-dev/kitchen.
async fn rebuild_job() -> laravel::Result<RebuildDockerfileImage> {
    Job::query().delete().await?;
    JobLine::query().delete().await?;
    let user = app::models::User::factory().create().await?;
    let job = create!(Job {
        kind: JobKind::Rebuild,
        machine: app::actions::launch::rebuild_machine(&"moyn-dev/kitchen".parse()?).as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await?;

    Ok(RebuildDockerfileImage {
        job,
        token: encrypted_token()?,
    })
}

/// The key's alias after a first Launch built it.
async fn built_once(app: &Application, queue: &queue::QueueFake) -> laravel::Result<(String, Shared, ProcessFake)> {
    let project = Shared::default();
    let processes = sc(&project);
    let job = recorded_launch().await?;
    launched(app, queue, &job).await?;
    let (alias, _) = alias_and_key(&stored_log().await?);

    Ok((alias, project, processes))
}

#[laravel::test(app = live_app)]
async fn a_rebuild_moves_the_alias_only_after_verification_and_keeps_the_image_before(
    app: Application,
) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let (alias, project, processes) = built_once(&app, &queue).await?;
    project.lock().unwrap().import_fingerprint = Some(NEW.to_owned());
    let before = processes.ran().len();

    let rebuild = rebuild_job().await?;
    let id = rebuild.job.id;
    app.job(rebuild).await.assert_succeeded();

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(id).await?.state, JobState::Done, "{log}");
    let previous = alias.replace("kitchen-dockerfile-", "kitchen-dockerfile-previous-");
    let mut aliases = project.lock().unwrap().aliases.clone();
    aliases.sort();
    assert_eq!(
        aliases,
        [
            (alias.clone(), NEW.to_owned()),
            (previous.clone(), FINGERPRINT.to_owned())
        ]
    );
    let commands: Vec<String> = processes.ran()[before..]
        .iter()
        .map(|p| p.command().to_owned())
        .collect();
    let verified = commands
        .iter()
        .position(|c| c.contains("/kv-") && c.contains("set -u"))
        .unwrap();
    let moved = commands
        .iter()
        .position(|c| c.starts_with(&format!("sc image alias set {alias} {NEW}")))
        .expect("the alias moved");
    assert!(verified < moved, "{commands:#?}");
    assert!(
        log.contains(&format!("{alias} is {FINGERPRINT}; building it again")),
        "{log}"
    );
    assert!(
        log.contains(&format!("the image before, {FINGERPRINT}, is {previous}")),
        "{log}"
    );
    assert!(log.contains(&format!("rebuilt, {alias} is {NEW}")), "{log}");
    assert!(
        ran(&processes, &format!("sc create {PROJECT}/{BOX}")).len() == 1,
        "a rebuild creates no Box"
    );

    // A third generation: the image two builds back goes, the key keeps two.
    let third = "0123012301230123012301230123012301230123012301230123012301230123";
    project.lock().unwrap().import_fingerprint = Some(third.to_owned());
    let rebuild = rebuild_job().await?;
    app.job(rebuild).await.assert_succeeded();
    let mut aliases = project.lock().unwrap().aliases.clone();
    aliases.sort();
    assert_eq!(aliases, [(alias, third.to_owned()), (previous.clone(), NEW.to_owned())]);
    assert_eq!(ran(&processes, &format!("sc image rm {previous}")).len(), 1);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_rebuild_that_fails_verification_leaves_the_image_before(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let (alias, project, processes) = built_once(&app, &queue).await?;
    {
        let mut project = project.lock().unwrap();
        project.import_fingerprint = Some(NEW.to_owned());
        project.verify_exit = 1;
    }

    let rebuild = rebuild_job().await?;
    let id = rebuild.job.id;
    app.job(rebuild).await.assert_succeeded();

    let job = Job::find_or_fail(id).await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(failure.contains("in its verify phase"), "{failure}");
    assert!(failure.contains("still names the image it named before"), "{failure}");
    assert_eq!(
        project.lock().unwrap().aliases,
        [(alias.clone(), FINGERPRINT.to_owned())]
    );
    assert!(
        ran(&processes, "sc image alias set kitchen-dockerfile-").len() == 1,
        "the alias moved"
    );
    assert!(
        project
            .lock()
            .unwrap()
            .machines
            .iter()
            .all(|m| !m.starts_with("kb-") && !m.starts_with("kv-"))
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_rebuild_of_a_repository_without_image_builds_nothing(app: Application) -> laravel::Result<()> {
    let _queue = queue::fake();
    let _http = github(&[("kitchen-setup.toml", "100644", b"[setup]\napt = [\"jq\"]\n")]);
    let processes = sc(&Shared::default());

    let rebuild = rebuild_job().await?;
    let id = rebuild.job.id;
    app.job(rebuild).await.assert_succeeded();

    let job = Job::find_or_fail(id).await?;
    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.failure
            .unwrap_or_default()
            .contains("has no [image] on its default branch")
    );
    assert!(ran(&processes, "sc create").is_empty());

    Ok(())
}

const SERVICE: &str = "/etc/sandcastle/image-build/kitchen";

/// A Kitchen enrolled with an image build service.
fn service_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
            ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
            ("KITCHEN_PROXY_URL", "https://proxy.example.dev"),
            ("KITCHEN_PROXY_API_KEY", "proxy-key-12345678"),
            ("KITCHEN_IMAGE_BUILD_SERVICE", SERVICE),
        ])
        .create()
}

/// The arguments of the one `sc image build remote` that ran.
fn remote_build(processes: &ProcessFake) -> (Vec<String>, Vec<u8>) {
    let remote: Vec<Invocation> = processes
        .ran()
        .into_iter()
        .filter(|process| process.command().starts_with("sc image build remote "))
        .collect();
    assert_eq!(remote.len(), 1, "{remote:?}");
    let arguments = remote[0]
        .arguments()
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();

    (arguments, remote[0].input().unwrap_or_default().to_vec())
}

fn flag(arguments: &[String], name: &str) -> String {
    arguments
        .iter()
        .skip_while(|argument| *argument != name)
        .nth(1)
        .unwrap_or_else(|| panic!("{name} in {arguments:?}"))
        .clone()
}

/// The build job a first Launch started, as its log names it.
async fn build_job() -> laravel::Result<Job> {
    Ok(Job::first_where(Job::kind.eq(JobKind::Build))
        .await?
        .expect("a build job"))
}

#[laravel::test(app = service_app)]
async fn with_the_build_service_a_miss_builds_there_and_never_creates_a_builder(
    app: Application,
) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let project = Shared::default();
    let processes = sc(&project);
    let job = recorded_launch().await?;

    launched(&app, &queue, &job).await?;

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done, "{log}");
    assert!(ran(&processes, "/kb-").is_empty(), "a builder Box was touched");
    let (arguments, stdin) = remote_build(&processes);
    let (alias, key) = alias_and_key(&log);
    let build = build_job().await?;
    assert_eq!(flag(&arguments, "--service"), SERVICE);
    assert_eq!(flag(&arguments, "--key"), key);
    assert_eq!(flag(&arguments, "--repository-id"), REPOSITORY_ID.to_string());
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    assert_eq!(flag(&arguments, "--arch"), arch);
    assert_eq!(
        flag(&arguments, "--request-id"),
        format!(
            "kitchen-{}-{}",
            build.id,
            build.attempt_started_at.expect("an attempt").as_second()
        )
    );
    let commit = log
        .split("from refs/heads/main at ")
        .nth(1)
        .and_then(|rest| rest.get(..40))
        .expect("the commit in the log");
    assert_eq!(flag(&arguments, "--commit"), commit);
    assert!(!arguments.contains(&"--refresh".to_owned()), "{arguments:?}");
    // stdin is the builder's tar: the base, the recipe and the kept context.
    let mut names = Vec::new();
    for entry in tar::Archive::new(stdin.as_slice()).entries()? {
        names.push(entry?.path()?.to_string_lossy().into_owned());
    }
    for name in ["base/Dockerfile", "recipe/Dockerfile", "context/packages.txt"] {
        assert!(names.contains(&name.to_owned()), "{name} in {names:?}");
    }
    // The worker runs `docker build -f recipe/<--recipe>`: it names the file the tar holds.
    let recipe = format!("recipe/{}", flag(&arguments, "--recipe"));
    assert!(names.contains(&recipe), "{recipe} in {names:?}");
    // The packaged image is imported from --out, verified, and only then aliased.
    let out = flag(&arguments, "--out");
    assert!(ran(&processes, "sc image import ")[0].starts_with(&format!("sc image import {out} ")));
    assert_eq!(ran(&processes, "sc create /sc/acme/boxes/kv-").len(), 1);
    assert_eq!(project.lock().unwrap().aliases, [(alias, FINGERPRINT.to_owned())]);
    assert_eq!(
        ran(&processes, &format!("sc create {PROJECT}/{BOX}")),
        [format!(
            "sc create {PROJECT}/{BOX} --image {FINGERPRINT} --port 3773 --nesting --kvm"
        )]
    );
    for line in [
        "Dockerfile image: the build service builds it in an isolated worker\n",
        "-- service: submitted\n",
        "Dockerfile image: build service job bj-1\n",
        "Dockerfile image: builder done, 4s\n",
        "Dockerfile image: build done, 95s\n",
        "Dockerfile image: packaged, rootfs sha256 abc\nDockerfile image: package done, 30s\n",
        "Dockerfile image: import done, ",
        "verified: systemd",
    ] {
        assert!(log.contains(line), "{line} in {log}");
    }

    // No secret reaches the service: not on a command line, not on stdin, not in the environment.
    let mut checked = 0;
    for process in processes.ran() {
        let command = process.command().to_owned();
        if !command.starts_with("sc image build ") {
            continue;
        }
        checked += 1;
        let stdin = String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned();
        for secret in [
            "ghs_",
            "ghu_",
            "ghr_",
            "proxy-key-12345678",
            "kitchen-secret",
            "GH_TOKEN",
        ] {
            assert!(
                !command.contains(secret) && !stdin.contains(secret),
                "{secret} in {command}"
            );
        }
        assert!(!process.inherits_env(), "{command}");
        for name in ["GH_TOKEN", "APP_KEY", "KITCHEN_PROXY_API_KEY", "GITHUB_CLIENT_SECRET"] {
            assert!(process.env(name).is_none(), "{name} in {command}");
        }
    }
    assert_eq!(checked, 1);

    Ok(())
}

#[laravel::test(app = service_app)]
async fn a_build_the_service_refuses_stops_with_its_phase_and_leaves_the_alias(
    app: Application,
) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let project = Shared::new(Mutex::new(Project {
        remote_result: Some(
            json!({"ok": false, "job_id": "bj-2", "phase": "build", "code": "build_failed",
            "message": "docker build of the repository's Dockerfile failed."}),
        ),
        ..Project::default()
    }));
    let processes = sc(&project);
    let job = recorded_launch().await?;

    launched(&app, &queue, &job).await?;

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(
        failure.contains("in its build phase: docker build of the repository's Dockerfile failed."),
        "{failure}"
    );
    assert!(failure.contains("does not fall back"), "{failure}");
    assert!(ran(&processes, "/kb-").is_empty());
    assert!(ran(&processes, "/kv-").is_empty());
    assert!(ran(&processes, "sc image import").is_empty());
    assert!(ran(&processes, "sc image alias set").is_empty());
    assert!(project.lock().unwrap().aliases.is_empty());
    assert!(ran(&processes, &format!("sc create {PROJECT}/{BOX}")).is_empty());

    Ok(())
}

#[laravel::test(app = service_app)]
async fn a_service_build_that_runs_out_of_time_is_cancelled(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let project = Shared::new(Mutex::new(Project {
        remote_timed_out: true,
        ..Project::default()
    }));
    let processes = sc(&project);
    let job = recorded_launch().await?;

    launched(&app, &queue, &job).await?;

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(
        failure.contains("in its build phase: docker build did not finish in time."),
        "{failure}"
    );
    let (arguments, _) = remote_build(&processes);
    assert_eq!(
        ran(&processes, "sc image build service cancel "),
        [format!(
            "sc image build service cancel --service {SERVICE} --repository-id {REPOSITORY_ID} --request-id {}",
            flag(&arguments, "--request-id")
        )]
    );
    assert!(ran(&processes, "sc image import").is_empty());

    Ok(())
}

#[laravel::test(app = service_app)]
async fn a_rebuild_on_the_service_asks_it_to_build_again(app: Application) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let (alias, project, processes) = built_once(&app, &queue).await?;
    project.lock().unwrap().import_fingerprint = Some(NEW.to_owned());
    project.lock().unwrap().remote_result = Some(json!({"ok": true, "job_id": "bj-3", "fingerprint": NEW,
        "sha256": "def", "architecture": "x86_64", "contract_version": 1, "phases": []}));
    let before = processes.ran().len();

    let rebuild = rebuild_job().await?;
    let id = rebuild.job.id;
    app.job(rebuild).await.assert_succeeded();

    let log = stored_log().await?;
    assert_eq!(Job::find_or_fail(id).await?.state, JobState::Done, "{log}");
    let rebuilt: Vec<String> = processes.ran()[before..]
        .iter()
        .map(|p| p.command().to_owned())
        .filter(|c| c.starts_with("sc image build remote "))
        .collect();
    assert_eq!(rebuilt.len(), 1);
    assert!(rebuilt[0].ends_with(" --refresh"), "{rebuilt:?}");
    assert!(
        rebuilt[0].contains(&format!("--request-id kitchen-{id}-")),
        "{rebuilt:?}"
    );
    assert!(log.contains(&format!("rebuilt, {alias} is {NEW}")), "{log}");

    Ok(())
}

#[laravel::test(app = service_app)]
async fn an_image_that_imports_as_another_fingerprint_than_the_service_packaged_is_refused(
    app: Application,
) -> laravel::Result<()> {
    let queue = queue::fake();
    let _http = github(&opted_in());
    let project = Shared::new(Mutex::new(Project {
        import_fingerprint: Some(NEW.to_owned()),
        ..Project::default()
    }));
    let processes = sc(&project);
    let job = recorded_launch().await?;

    launched(&app, &queue, &job).await?;

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Failed);
    let failure = job.failure.unwrap_or_default();
    assert!(failure.contains("in its import phase"), "{failure}");
    assert!(ran(&processes, "/kv-").is_empty());
    assert!(ran(&processes, "sc image alias set").is_empty());
    assert_eq!(ran(&processes, "sc image rm kitchen-dockerfile-candidate-").len(), 1);

    Ok(())
}
