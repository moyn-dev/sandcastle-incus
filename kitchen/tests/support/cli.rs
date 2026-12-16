//! What a test of an `/api/cli` endpoint starts from: a Kitchen with simulated GitHub, people who
//! sign in to the browser and to `sc`, and `sc`'s requests. A test file takes it in with
//! `mod support;` and `use support::cli::*;`.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use app::models::{Archive, BoxRecord, Job, JobKind, JobState, User};
use laravel::cache;
use laravel::foundation::ApplicationBuilder;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const SIMULATE_TOKEN: &str = "e2e-shared-secret";
pub const KITCHEN: &str = "https://kitchen.example.dev";
pub const PROJECT: &str = "/sc/acme/boxes";
pub const ORG: &str = "moyn-dev";

/// The Kitchen's configuration, to add to: `kitchen().with_env("KITCHEN_ADMINS", "ada").create()`.
pub fn kitchen() -> ApplicationBuilder {
    app::testing::configure().with_envs([
        ("APP_URL", KITCHEN),
        ("KITCHEN_GITHUB_ORG", ORG),
        ("KITCHEN_SC_BIN", "sc"),
        ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
    ])
}

pub fn simulated_app() -> Application {
    kitchen().create()
}

/// A person as simulated GitHub knows them: a member of the organization, with what they may do
/// in which repositories.
#[derive(Clone)]
pub struct Person {
    pub login: &'static str,
    fields: Vec<(&'static str, String)>,
}

impl Person {
    pub fn new(login: &'static str) -> Self {
        Self {
            login,
            fields: Vec::new(),
        }
    }

    /// Repositories the person reads and cannot write to, comma-separated `owner/name`.
    pub fn reads(self, repositories: &str) -> Self {
        self.with("read", repositories)
    }

    pub fn writes(self, repositories: &str) -> Self {
        self.with("write", repositories)
    }

    pub fn administers(self, repositories: &str) -> Self {
        self.with("admin", repositories)
    }

    /// Issues that exist, comma-separated `owner/name#n`.
    pub fn issues(self, issues: &str) -> Self {
        self.with("issues", issues)
    }

    /// Any other field of `POST /auth/simulate`, such as `pulls` or `kitchen_setup`.
    pub fn with(mut self, field: &'static str, value: &str) -> Self {
        self.fields.push((field, value.to_owned()));
        self
    }

    fn form(&self) -> Vec<(&'static str, String)> {
        let mut form = vec![("token", SIMULATE_TOKEN.to_owned()), ("login", self.login.to_owned())];
        form.extend(self.fields.iter().cloned());

        form
    }
}

/// A browser signs in as the person. Hand the answer to `.with_cookies_from(..)`.
pub async fn sign_in(app: &Application, person: &Person) -> TestResponse {
    app.post("/auth/simulate").form(person.form()).await
}

/// `sc` signs in as the person: a browser signs in and approves a new CLI sign-in, and the CLI
/// collects its token, which has a GitHub grant.
pub async fn cli_token(app: &Application, person: &Person) -> String {
    let browser = sign_in(app, person).await;

    cli_token_approved_by(app, &browser).await
}

/// The same, approved in a browser that is signed in already. The approval takes the GitHub
/// token out of that browser's session.
pub async fn cli_token_approved_by(app: &Application, browser: &TestResponse) -> String {
    let started = app
        .post("/api/cli/sign-ins")
        .json(json!({ "name": "sc in a test" }))
        .await
        .assert_created()
        .json();
    app.post("/cli")
        .with_cookies_from(browser)
        .form([("code", started["user_code"].as_str().unwrap())])
        .await
        .assert_ok();

    app.post("/api/cli/sign-ins/poll")
        .json(json!({ "secret": started["secret"] }))
        .await
        .assert_ok()
        .json()["token"]
        .as_str()
        .expect("a newly minted token")
        .to_owned()
}

/// Takes away what the CLI token asks GitHub with: its grant, and the access-only copy a launch
/// left. The next request that needs GitHub answers `428`.
pub async fn drop_grant(token: &str) -> laravel::Result<()> {
    let store = cache::store("database")?;
    store.forget(&grant_key(token)).await?;
    store.forget(&read_copy_key(token)).await?;

    Ok(())
}

/// Whether the token's grant, which a launch needs, is in the cache.
pub async fn grant_kept(token: &str) -> laravel::Result<bool> {
    cache::store("database")?.has(&grant_key(token)).await
}

/// Whether the access-only copy a launch leaves for reads is in the cache.
pub async fn read_copy_kept(token: &str) -> laravel::Result<bool> {
    cache::store("database")?.has(&read_copy_key(token)).await
}

pub fn grant_key(token: &str) -> String {
    format!("cli-grant:token:{}", sha256(token))
}

pub fn read_copy_key(token: &str) -> String {
    format!("cli-grant:read:{}", sha256(token))
}

pub fn sha256(text: &str) -> String {
    Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `sc`'s request: `method` is `GET`, `POST`, `PUT` or `DELETE`, `path` starts with `/api/cli/`.
pub async fn call(app: &Application, token: &str, method: &str, path: &str, body: Option<Value>) -> TestResponse {
    let request = match method {
        "GET" => app.get(path),
        "POST" => app.post(path),
        "PUT" => app.put(path),
        "DELETE" => app.delete(path),
        other => panic!("{other} is no method sc uses"),
    };
    let request = request.token(token).header("accept", "application/json");

    match body {
        Some(body) => request.json(body).await,
        None => request.await,
    }
}

pub async fn get(app: &Application, token: &str, path: &str) -> TestResponse {
    call(app, token, "GET", path, None).await
}

pub async fn post(app: &Application, token: &str, path: &str, body: Value) -> TestResponse {
    call(app, token, "POST", path, Some(body)).await
}

pub async fn put(app: &Application, token: &str, path: &str, body: Value) -> TestResponse {
    call(app, token, "PUT", path, Some(body)).await
}

pub async fn delete(app: &Application, token: &str, path: &str) -> TestResponse {
    call(app, token, "DELETE", path, None).await
}

pub async fn launch(app: &Application, token: &str, target: &str) -> TestResponse {
    post(app, token, "/api/cli/launches", json!({ "target": target })).await
}

pub async fn user(login: &str) -> laravel::Result<User> {
    Ok(User::first_where(User::login.eq(login)).await?.expect("signed in"))
}

/// A Box of `launcher` for issue `number` of `ORG/repo`, with its finished launch job. The
/// person must have signed in. Its Machine is in `sc ls` only when the test's fake lists it.
pub async fn launched_box(launcher: &str, repo: &str, number: u64) -> laravel::Result<(BoxRecord, Job)> {
    let user = user(launcher).await?;
    let machine = format!("{launcher}-{repo}-{number}");
    let record = create!(BoxRecord {
        machine: &machine,
        user_id: user.id,
        owner: ORG,
        repo: repo,
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        title: format!("Recorded title {number}"),
        launched_at: laravel::now(),
    })
    .await?;
    let job = create!(Job {
        kind: JobKind::Launch,
        machine: &machine,
        user_id: user.id,
        owner: ORG,
        repo: repo,
        state: JobState::Done,
    })
    .await?;

    Ok((record, job))
}

/// The archive of a deleted Box of `launcher` for issue `number` of `ORG/repo`. It has no file
/// until a test stores one, such as [`packed_archive`], at its `path()`.
pub async fn deleted_archive(launcher: &str, repo: &str, number: u64) -> laravel::Result<Archive> {
    let user = user(launcher).await?;
    create!(Archive {
        file: format!("{launcher}-{repo}-{number}.tar.zst"),
        machine: format!("{launcher}-{repo}-{number}"),
        user_id: user.id,
        owner: ORG,
        repo: repo,
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        deleted_at: laravel::now(),
    })
    .await
}

/// A Box's sessions as it packs them: one session `session` with one prompt.
pub fn packed_archive(session: &str) -> Vec<u8> {
    let prompt = serde_json::json!({
        "type": "user",
        "timestamp": "2026-12-04T10:00:00Z",
        "message": { "content": "Fix the archive" },
    });
    let data = format!("{prompt}\n");
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(1_800_000_000);
    header.set_cksum();
    let mut tar = tar::Builder::new(Vec::new());
    tar.append_data(
        &mut header,
        format!(".claude/projects/-home-lena-kitchen/{session}.jsonl"),
        data.as_bytes(),
    )
    .unwrap();

    zstd::encode_all(&tar.into_inner().unwrap()[..], 0).unwrap()
}

/// The Machines a fake Launch Project lists. Push a Box's name to have it running.
pub type Machines = Arc<Mutex<Vec<String>>>;

/// A fake Launch Project for `process::fake()`: `sc ls` lists `machines` as running, `sc create`
/// adds one, and a launch's connections answer as one that went well. Add what a test needs with
/// `.with(..)`, then call `.prevent_stray_processes()` and keep the handle in a named variable.
pub fn launch_project(machines: &Machines) -> ProcessFake {
    let listed = machines.clone();
    let created = machines.clone();

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let entries: Vec<Value> = listed
                .lock()
                .unwrap()
                .iter()
                .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
                .collect();
            let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] });
            process::result().output(listing.to_string())
        })
        .with("sc create *", move |invocation: &Invocation| {
            let path = invocation.command().split(' ').nth(2).unwrap_or_default();
            let name = path.rsplit('/').next().unwrap_or_default().to_owned();
            created.lock().unwrap().push(name);
            process::result().output("Machine created.\n")
        })
        .with("sc connect -q * -- true", "")
        .with("sc connect -q * tar -x -C *", "")
        .with(
            "sc connect -q *box.sh secrets*",
            "== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\nline one\nline two\n== 5. pairing\n\
             Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=abc\nApp link: t3code://pair?token=abc\n",
        )
}
