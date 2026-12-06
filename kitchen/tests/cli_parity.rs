//! What keeps a page and its `/api/cli` endpoint from drifting apart (#302):
//!
//! 1. The parity table. Each row names an endpoint and the web route that does the same thing.
//!    The test runs both as seven people and fails where they do not allow and refuse the same
//!    people in the same way.
//! 2. The source scan. A `cli_*` handler gets every record from the `actions::*` finder the web
//!    handler uses. It never decides who may see one.
//! 3. The contract. Every route of the issue is registered behind the CLI token guard, is built,
//!    and has a row in the table.
//!
//! The rows are in one file per group of endpoints under `tests/cli_parity/`.

mod support;

use std::any::Any;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use app::actions::github::GitHubTokenNeeded;
use laravel::process::ProcessFake;
use laravel::storage::{self, FakeDisk};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;
use support::cli::*;

#[path = "cli_parity/archives.rs"]
mod archives;
#[path = "cli_parity/box_lifecycle.rs"]
mod box_lifecycle;
#[path = "cli_parity/box_pairings.rs"]
mod box_pairings;
#[path = "cli_parity/box_sessions.rs"]
mod box_sessions;
#[path = "cli_parity/boxes.rs"]
mod boxes;
#[path = "cli_parity/cleanup.rs"]
mod cleanup;
#[path = "cli_parity/job_list.rs"]
mod job_list;
#[path = "cli_parity/jobs.rs"]
mod jobs;
#[path = "cli_parity/me.rs"]
mod me;
#[path = "cli_parity/repository_secrets.rs"]
mod repository_secrets;

/// The repository every subject is in.
pub const REPO: &str = "kitchen";

/// A subject's archive is of the issue this far above its Box's, so the two never share a name.
const ARCHIVED: u64 = 10_000;

/// The session in every subject's archive.
pub const SESSION: &str = "0b9c-session";

/// One endpoint and the web route that does the same thing.
pub struct Row {
    /// The endpoint as [`CONTRACT`] names it, such as `GET /cli/jobs/{job}`.
    pub endpoint: &'static str,
    pub web: fn(&Subject) -> Call,
    pub api: fn(&Subject) -> Call,
    /// What the row needs of `sc` beyond `sc ls`, which lists every subject's Box as running.
    pub sc: Option<fn(ProcessFake) -> ProcessFake>,
    /// Any other fake the row's calls need, such as `queue::fake()` for a row that starts a job.
    /// What it returns is kept until the row is through.
    pub fakes: Option<fn() -> Box<dyn Any>>,
}

/// What a call is made on. Each call gets a subject of its own, so a row that stops or deletes
/// its Box does not disturb the next call.
#[derive(Debug)]
pub struct Subject {
    /// A Box of the launcher's for an issue of `moyn-dev/kitchen`.
    pub machine: String,
    /// That Box's finished launch job.
    pub job: u64,
    /// The archive of another, deleted Box of the launcher's in the same repository. Its file is
    /// stored, with one session, [`SESSION`].
    pub archive: u64,
    /// `moyn-dev/kitchen`, as a path: `owner/repo`.
    pub repository: String,
}

/// A request. A web call's body is sent as a form, an API call's as JSON.
pub struct Call {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
}

impl Call {
    pub fn get(path: impl Into<String>) -> Self {
        Self::new("GET", path)
    }

    pub fn post(path: impl Into<String>) -> Self {
        Self::new("POST", path)
    }

    pub fn put(path: impl Into<String>) -> Self {
        Self::new("PUT", path)
    }

    pub fn delete(path: impl Into<String>) -> Self {
        Self::new("DELETE", path)
    }

    pub fn with(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    fn new(method: &'static str, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            body: None,
        }
    }
}

/// The people every row is run as. All are members of the organization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    /// Launched the subject's Box and writes to the repository.
    Launcher,
    /// Writes to the repository.
    Writer,
    /// Reads the repository.
    Reader,
    /// Administers the repository on GitHub. Not a Kitchen admin.
    RepositoryAdmin,
    /// Reads another repository only.
    Stranger,
    /// A Kitchen admin, who reads another repository only.
    KitchenAdmin,
    /// Reads the repository, and has no GitHub token: the browser's session has none and the
    /// CLI token's grant is gone.
    Grantless,
}

impl Who {
    const ALL: [Self; 7] = [
        Self::Launcher,
        Self::Writer,
        Self::Reader,
        Self::RepositoryAdmin,
        Self::Stranger,
        Self::KitchenAdmin,
        Self::Grantless,
    ];

    fn person(self) -> Person {
        let kitchen = format!("{ORG}/{REPO}");
        match self {
            Self::Launcher => Person::new("lena").writes(&kitchen),
            Self::Writer => Person::new("wanda").writes(&kitchen),
            Self::Reader => Person::new("rita").reads(&kitchen),
            Self::RepositoryAdmin => Person::new("rae").administers(&kitchen),
            Self::Stranger => Person::new("sam").reads("moyn-dev/other"),
            Self::KitchenAdmin => Person::new("ada").reads("moyn-dev/other"),
            Self::Grantless => Person::new("gus").reads(&kitchen),
        }
    }
}

/// How a page or an endpoint answered, as far as "who may" goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Allowed,
    /// No such thing, or the person may not see it.
    NotFound,
    /// The person sees it and may not do this.
    Forbidden,
    /// The web's trip through GitHub, the API's `428`.
    NeedsGitHub,
    Other(u16),
}

impl Outcome {
    fn of_web(response: &TestResponse) -> Self {
        if response.error().is_some_and(|error| error.is::<GitHubTokenNeeded>()) {
            return Self::NeedsGitHub;
        }
        match response.status().as_u16() {
            200..=399 => Self::Allowed,
            status => Self::of_refusal(status),
        }
    }

    fn of_api(response: &TestResponse) -> Self {
        match response.status().as_u16() {
            200..=299 => Self::Allowed,
            428 => Self::NeedsGitHub,
            status => Self::of_refusal(status),
        }
    }

    fn of_refusal(status: u16) -> Self {
        match status {
            404 => Self::NotFound,
            403 => Self::Forbidden,
            other => Self::Other(other),
        }
    }
}

struct SignedIn {
    who: Who,
    browser: TestResponse,
    token: String,
}

fn parity_app() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada").create()
}

/// Everyone signs in to the browser and to `sc`. Approving `sc`'s sign-in takes the GitHub token
/// out of the browser's session, so everyone but the grantless person signs in once more.
async fn everyone(app: &Application) -> laravel::Result<Vec<SignedIn>> {
    let mut people = Vec::new();
    for who in Who::ALL {
        let person = who.person();
        let mut browser = sign_in(app, &person).await;
        let token = cli_token_approved_by(app, &browser).await;
        if who == Who::Grantless {
            drop_grant(&token).await?;
        } else {
            browser = sign_in(app, &person).await;
        }
        people.push(SignedIn { who, browser, token });
    }

    Ok(people)
}

struct Subjects {
    made: u64,
    machines: Machines,
    /// The one disk the archives are stored on. A disk can be faked only before the app first
    /// uses one, so it is installed once, before the first row.
    disk: FakeDisk,
}

impl Subjects {
    async fn next(&mut self) -> laravel::Result<Subject> {
        self.made += 1;
        let (record, job) = launched_box("lena", REPO, self.made).await?;
        let archive = deleted_archive("lena", REPO, ARCHIVED + self.made).await?;
        self.disk.put(&archive.path(), packed_archive(SESSION)).await?;
        self.machines.lock().unwrap().push(record.machine.clone());

        Ok(Subject {
            machine: record.machine,
            job: job.id,
            archive: archive.id,
            repository: format!("{ORG}/{REPO}"),
        })
    }
}

fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    rows.extend(jobs::rows());
    rows.extend(boxes::rows());
    rows.extend(box_lifecycle::rows());
    rows.extend(box_pairings::rows());
    rows.extend(box_sessions::rows());
    rows.extend(archives::rows());
    rows.extend(job_list::rows());
    rows.extend(repository_secrets::rows());
    rows.extend(cleanup::rows());
    rows.extend(me::rows());

    rows
}

async fn send_web(app: &Application, browser: &TestResponse, call: Call) -> TestResponse {
    let request = match call.method {
        "GET" => app.get(&call.path),
        "POST" => app.post(&call.path),
        "PUT" => app.put(&call.path),
        "DELETE" => app.delete(&call.path),
        other => panic!("{other} is no method a page uses"),
    };
    let request = request.with_cookies_from(browser);

    match call.body {
        Some(body) => request.form(body).await,
        None => request.await,
    }
}

#[laravel::test(app = parity_app)]
async fn web_and_api_allow_and_refuse_the_same_people(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let people = everyone(&app).await?;
    let mut subjects = Subjects {
        made: 0,
        machines: Arc::new(Mutex::new(Vec::new())),
        disk,
    };

    let mut differences = Vec::new();
    for row in rows() {
        assert!(
            CONTRACT
                .iter()
                .any(|(method, path, _)| format!("{method} {path}") == row.endpoint),
            "{} is no endpoint of the contract",
            row.endpoint
        );
        let mut project = launch_project(&subjects.machines);
        if let Some(more) = row.sc {
            project = more(project);
        }
        let _processes = project.prevent_stray_processes();
        let _fakes = row.fakes.map(|fakes| fakes());

        for person in &people {
            let subject = subjects.next().await?;
            let web = send_web(&app, &person.browser, (row.web)(&subject)).await;
            let subject = subjects.next().await?;
            let call = (row.api)(&subject);
            let api = call_api(&app, &person.token, call).await;

            let (web, api) = (Outcome::of_web(&web), Outcome::of_api(&api));
            if web != api {
                differences.push(format!(
                    "{} as {:?}: the page {web:?}, the API {api:?}",
                    row.endpoint, person.who
                ));
            }
        }
    }

    assert!(
        differences.is_empty(),
        "web and API disagree:\n{}",
        differences.join("\n")
    );

    Ok(())
}

async fn call_api(app: &Application, token: &str, request: Call) -> TestResponse {
    call(app, token, request.method, &request.path, request.body).await
}

/// Every route of the issue's API contract: method, path as the issue writes it, and a path to
/// try it with. `GET /cli/jobs/{job}` was there before and is in the table too.
const CONTRACT: &[(&str, &str, &str)] = &[
    ("GET", "/cli/boxes", "/cli/boxes"),
    ("GET", "/cli/boxes/{box}", "/cli/boxes/nobody-nothing-1"),
    ("POST", "/cli/boxes/{box}/stop", "/cli/boxes/nobody-nothing-1/stop"),
    ("DELETE", "/cli/boxes/{box}", "/cli/boxes/nobody-nothing-1"),
    (
        "POST",
        "/cli/boxes/{box}/pairing",
        "/cli/boxes/nobody-nothing-1/pairing",
    ),
    (
        "GET",
        "/cli/boxes/{box}/sessions",
        "/cli/boxes/nobody-nothing-1/sessions",
    ),
    (
        "GET",
        "/cli/boxes/{box}/sessions/{session}",
        "/cli/boxes/nobody-nothing-1/sessions/0123",
    ),
    ("GET", "/cli/jobs", "/cli/jobs"),
    ("GET", "/cli/jobs/{job}", "/cli/jobs/999999"),
    ("GET", "/cli/archives/{archive}", "/cli/archives/999999"),
    (
        "GET",
        "/cli/archives/{archive}/sessions/{session}",
        "/cli/archives/999999/sessions/0123",
    ),
    (
        "GET",
        "/cli/archives/{archive}/download",
        "/cli/archives/999999/download",
    ),
    (
        "GET",
        "/cli/repositories/{owner}/{repo}/secrets",
        "/cli/repositories/moyn-dev/kitchen/secrets",
    ),
    (
        "PUT",
        "/cli/repositories/{owner}/{repo}/secrets/{name}",
        "/cli/repositories/moyn-dev/kitchen/secrets/API_KEY",
    ),
    (
        "DELETE",
        "/cli/repositories/{owner}/{repo}/secrets/{name}",
        "/cli/repositories/moyn-dev/kitchen/secrets/API_KEY",
    ),
    ("GET", "/cli/cleanup", "/cli/cleanup"),
    ("PUT", "/cli/cleanup/mode", "/cli/cleanup/mode"),
    ("POST", "/cli/cleanup/runs", "/cli/cleanup/runs"),
    (
        "POST",
        "/cli/cleanup/boxes/{box}/runs",
        "/cli/cleanup/boxes/nobody-nothing-1/runs",
    ),
    ("GET", "/cli/me", "/cli/me"),
    ("GET", "/cli/admin/github-app", "/cli/admin/github-app"),
];

/// A route that is not registered in the CLI group does not answer `401`: `/api/<x>` falls
/// through to the pages, which send a guest to sign in.
#[laravel::test(app = parity_app)]
async fn every_route_of_the_contract_is_behind_the_cli_token_guard(app: Application) {
    for (method, path, sample) in CONTRACT {
        let answer = call(&app, "not-a-token", method, &format!("/api{sample}"), None).await;
        assert_eq!(
            answer.status().as_u16(),
            401,
            "{method} {path} is not registered behind the CLI token guard"
        );
    }
}

/// Every route of the contract is built, and the table holds each of them.
#[laravel::test(app = parity_app)]
async fn every_endpoint_is_built_and_in_the_parity_table(app: Application) {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(&app, &Who::Reader.person()).await;
    let in_table: Vec<&str> = rows().iter().map(|row| row.endpoint).collect();

    for (method, path, sample) in CONTRACT {
        let answer = call(&app, &token, method, &format!("/api{sample}"), None).await;
        let endpoint = format!("{method} {path}");
        assert_ne!(answer.status().as_u16(), 501, "{endpoint} is not built");
        assert!(
            in_table.contains(&endpoint.as_str()),
            "{endpoint} has no row in tests/cli_parity/"
        );
    }
}

/// What a `cli_*` handler must leave to `actions`: asking GitHub who may, comparing user ids,
/// and loading a Box, an archive or a job itself. Each is a way to apply another rule than the
/// page does.
const LEFT_TO_ACTIONS: &[&str] = &[
    "repository_access(",
    "can_read(",
    "can_write(",
    "is_admin(",
    "BoxRecord::first_where",
    "BoxRecord::find(",
    "Archive::find(",
    "Archive::first_where",
    "Job::find(",
    "Job::first_where",
    ".user_id ==",
    ".user_id !=",
];

/// The lines of a handler's source that do what [`LEFT_TO_ACTIONS`] names, as `line: text`.
fn violations(source: &str) -> Vec<String> {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| LEFT_TO_ACTIONS.iter().any(|pattern| line.contains(pattern)))
        .map(|(number, line)| format!("{}: {}", number + 1, line.trim()))
        .collect()
}

#[test]
fn no_cli_handler_decides_who_may_see_a_record() {
    let handlers = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/http/handlers");
    let mut scanned = 0;
    let mut found = Vec::new();
    for entry in fs::read_dir(&handlers).expect("the handlers directory") {
        let path = entry.expect("a directory entry").path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        // `cli_approval.rs` is the browser's page, where the person approves a sign-in.
        if !name.starts_with("cli_") || !name.ends_with(".rs") || name == "cli_approval.rs" {
            continue;
        }
        scanned += 1;
        let source = fs::read_to_string(&path).expect("a handler's source");
        found.extend(violations(&source).into_iter().map(|line| format!("{name}:{line}")));
    }

    assert!(
        scanned >= 20,
        "only {scanned} cli_* handlers were found in {handlers:?}"
    );
    assert!(
        found.is_empty(),
        "a cli_* handler gets its records from the actions::* finder the page uses:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_scan_finds_each_way_around_the_shared_finders() {
    let handler = "\
        let job = Job::find(id).await?.or_abort(404)?;\n\
        if job.user_id != user.id {\n\
        // Job::find( in a comment is no call.\n\
        let record = BoxRecord::first_where(BoxRecord::machine.eq(machine)).await?;\n\
        if record.user_id == user.id {\n\
        let archive = Archive::find(id).await?;\n\
        if github::repository_access(&token, &repository).await? == RepositoryAccess::None {\n\
        if github::can_read(&token, &repository).await? {\n\
        let job = jobs::visible(source, &user, id).await?;\n";

    let found = violations(handler);

    assert_eq!(found.len(), 7, "{found:#?}");
    assert!(found[0].starts_with("1: "), "{found:#?}");
    assert!(!found.iter().any(|line| line.contains("comment")), "{found:#?}");
    assert!(!found.iter().any(|line| line.contains("jobs::visible")), "{found:#?}");
}
