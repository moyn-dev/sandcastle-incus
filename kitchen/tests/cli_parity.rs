//! What keeps a page and its `/api/cli` endpoint from drifting apart (#302):
//!
//! 1. The parity table. Each row names an endpoint and the web route that does the same thing.
//!    The test runs both as eight people and fails where they do not allow and refuse the same
//!    people in the same way, and where a list names other records to a person than its page.
//! 2. The source scan. A `cli_*` handler gets every record from the `actions::*` finder the web
//!    handler uses. It never decides who may see one.
//! 3. The contract. Every route of the issue is registered behind the CLI token guard, is built,
//!    has a row in the table, and limits its body when it takes one.
//!
//! The rows are in one file per group of endpoints under `tests/cli_parity/`.

#[allow(dead_code)]
#[path = "github_app/support.rs"]
mod github_app;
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
#[path = "cli_parity/box_t3.rs"]
mod box_t3;
#[path = "cli_parity/boxes.rs"]
mod boxes;
#[path = "cli_parity/cleanup.rs"]
mod cleanup;
#[path = "cli_parity/github_failing.rs"]
mod github_failing;
#[path = "cli_parity/job_list.rs"]
mod job_list;
#[path = "cli_parity/jobs.rs"]
mod jobs;
#[path = "cli_parity/jot.rs"]
mod jot;
#[path = "cli_parity/mcp.rs"]
mod mcp;
#[path = "cli_parity/me.rs"]
mod me;
#[path = "cli_parity/repository_secrets.rs"]
mod repository_secrets;
#[path = "cli_parity/tools.rs"]
mod tools;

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
    /// For a list: where its records are, as `(list, field)`, such as `("boxes", "machine")`. The
    /// page's props and the endpoint's answer have the same lists, and must name the same
    /// records to each person. Both calls of such a row are made on one subject, so they read
    /// the same records. Empty for a row that is no list.
    pub records: &'static [(&'static str, &'static str)],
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
    /// A Kitchen admin who reads the repository: the one person Cleanup's run for one Box is for.
    KitchenAdminReader,
    /// Reads the repository, and has no GitHub token: the browser's session has none and the
    /// CLI token's grant is gone.
    Grantless,
}

impl Who {
    const ALL: [Self; 8] = [
        Self::Launcher,
        Self::Writer,
        Self::Reader,
        Self::RepositoryAdmin,
        Self::Stranger,
        Self::KitchenAdmin,
        Self::KitchenAdminReader,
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
            Self::KitchenAdminReader => Person::new("ava").reads(&kitchen),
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
    kitchen().with_env("KITCHEN_ADMINS", "ada,ava").create()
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
    rows.extend(box_t3::rows());
    rows.extend(archives::rows());
    rows.extend(job_list::rows());
    rows.extend(repository_secrets::rows());
    rows.extend(cleanup::rows());
    rows.extend(jot::rows());
    rows.extend(me::rows());
    rows.extend(tools::rows());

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

        let mut allowed = false;
        for person in &people {
            let mut subject = subjects.next().await?;
            let web_call = (row.web)(&subject);
            let asked = web_call.path.clone();
            let web = send_web(&app, &person.browser, web_call).await;
            if row.records.is_empty() {
                subject = subjects.next().await?;
            }
            let api = call_api(&app, &person.token, (row.api)(&subject)).await;

            let outcomes = (Outcome::of_web(&web), Outcome::of_api(&api));
            if outcomes.0 != outcomes.1 {
                differences.push(format!(
                    "{} as {:?}: the page {:?}, the API {:?}",
                    row.endpoint, person.who, outcomes.0, outcomes.1
                ));
                continue;
            }
            if outcomes.0 != Outcome::Allowed {
                continue;
            }
            allowed = true;
            if row.records.is_empty() {
                continue;
            }
            let page = web.assert_inertia();
            let (on_page, answered) = (
                records(row.records, |list| page.prop(list).cloned()),
                records(row.records, |list| api.json().get(list).cloned()),
            );
            if on_page != answered {
                differences.push(format!(
                    "{} ({asked}) as {:?}: the page names {on_page:?}, the API {answered:?}",
                    row.endpoint, person.who
                ));
            }
        }
        if !allowed {
            differences.push(format!(
                "{}: nobody is let in by both, so the row compares no success",
                row.endpoint
            ));
        }
    }

    assert!(
        differences.is_empty(),
        "web and API disagree:\n{}",
        differences.join("\n")
    );

    Ok(())
}

/// The records of the lists `lists` names, as `list field=value`, sorted.
fn records(lists: &[(&str, &str)], list_of: impl Fn(&str) -> Option<Value>) -> Vec<String> {
    let mut found = Vec::new();
    for (list, field) in lists {
        let rows = list_of(list).unwrap_or_else(|| panic!("no list `{list}`"));
        for row in rows.as_array().unwrap_or_else(|| panic!("`{list}` is no list")) {
            found.push(format!("{list} {field}={}", row[field]));
        }
    }
    found.sort();

    found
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
    ("GET", "/cli/boxes/{box}/t3", "/cli/boxes/nobody-nothing-1/t3"),
    (
        "DELETE",
        "/cli/boxes/{box}/t3/sessions/{id}",
        "/cli/boxes/nobody-nothing-1/t3/sessions/5f0c1d2e-aaaa-bbbb-cccc-0123456789ab",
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
    ("GET", "/cli/jot", "/cli/jot"),
    ("PUT", "/cli/jot", "/cli/jot"),
    ("DELETE", "/cli/jot", "/cli/jot"),
    ("GET", "/cli/me", "/cli/me"),
    ("GET", "/cli/tools", "/cli/tools"),
    ("GET", "/cli/admin/github-app", "/cli/admin/github-app"),
    ("GET", "/cli/tokens", "/cli/tokens"),
    ("DELETE", "/cli/tokens/{token}", "/cli/tokens/999999"),
    ("POST", "/cli/admin/revocations", "/cli/admin/revocations"),
];

/// Endpoints no page does the same as, so the table has nothing to compare them with. Each one
/// is named here with the reason, and has tests of who may in a file of its own. An endpoint
/// that gets a page moves from here into the table.
const WITHOUT_A_PAGE: &[(&str, &str)] = &[
    // No page lists a person's CLI tokens (#314). `tests/cli_tokens.rs` has who may see whose.
    ("GET /cli/tokens", "no page lists CLI tokens"),
    ("DELETE /cli/tokens/{token}", "no page revokes a CLI token"),
    // A Kitchen admin's cut-off of a person exists in `sc` only (#314).
    ("POST /cli/admin/revocations", "no page cuts a person off"),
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

/// What `sc` sends that is no route of the issue's contract and takes a body or could.
const OTHER_WRITES: &[(&str, &str)] = &[
    ("POST", "/cli/sign-ins"),
    ("POST", "/cli/sign-ins/poll"),
    ("DELETE", "/cli/token"),
    ("POST", "/cli/launches"),
];

/// Above the largest limit a route sets (a secret's `PUT`, 512 KiB) and below the 2 MB the
/// framework gives a route that sets none.
const TOO_LARGE: usize = 600 * 1024;

/// `kitchen/AGENTS.md`: a `POST`, `PUT` or `DELETE` under `/cli/` has a limit of its own.
#[laravel::test(app = parity_app)]
async fn every_route_that_is_no_get_limits_its_body(app: Application) {
    let token = cli_token(&app, &Who::Reader.person()).await;
    let body = serde_json::json!({ "padding": "x".repeat(TOO_LARGE) });
    let writes = CONTRACT
        .iter()
        .filter(|(method, _, _)| *method != "GET")
        .map(|(method, path, sample)| (*method, *path, *sample))
        .chain(OTHER_WRITES.iter().map(|(method, path)| (*method, *path, *path)));

    let mut asked = 0;
    for (method, path, sample) in writes {
        let answer = call(&app, &token, method, &format!("/api{sample}"), Some(body.clone())).await;
        assert_eq!(
            answer.status().as_u16(),
            413,
            "{method} {path} sets no body limit and takes the framework's 2 MB"
        );
        asked += 1;
    }
    assert_eq!(
        asked, 17,
        "a route that is no GET was added or removed: check its limit"
    );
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
        let exempt = WITHOUT_A_PAGE.iter().any(|(without, _)| *without == endpoint);
        assert!(
            in_table.contains(&endpoint.as_str()) != exempt,
            "{endpoint} has a row in tests/cli_parity/ or is in WITHOUT_A_PAGE, and not both"
        );
    }
    for (endpoint, _) in WITHOUT_A_PAGE {
        assert!(
            CONTRACT
                .iter()
                .any(|(method, path, _)| format!("{method} {path}") == *endpoint),
            "{endpoint} is in WITHOUT_A_PAGE and not in the contract"
        );
    }
}

/// What a `cli_*` handler must leave to `actions`: asking GitHub who may, and, in [`left_to_actions`],
/// comparing user ids and loading a Box, an archive or a job itself. Each is a way to apply
/// another rule than the page does.
const ASKS_GITHUB: &[&str] = &["repository_access(", "can_read(", "can_write(", "is_admin("];

/// The models whose records a finder decides on. Any call on the model itself loads records:
/// `find`, `first_where`, `query`, `all` and whatever is added later.
const DECIDED_BY_FINDERS: &[&str] = &["BoxRecord::", "Archive::", "Job::"];

fn left_to_actions(line: &str) -> bool {
    let compares_user_ids = line.contains("user_id") && (line.contains("==") || line.contains("!="));
    let loads = DECIDED_BY_FINDERS.iter().any(|model| {
        line.match_indices(model).any(|(at, _)| {
            // `actions::Job::` and `JobKind::` are not the model `Job`.
            let before = line[..at].chars().next_back();
            let called = line[at + model.len()..].chars().next();
            !before.is_some_and(|c| c.is_alphanumeric() || c == '_') && called.is_some_and(char::is_lowercase)
        })
    });

    compares_user_ids || loads || ASKS_GITHUB.iter().any(|call| line.contains(call))
}

/// The lines of a handler's source that do what [`left_to_actions`] names, as `line: text`.
fn violations(source: &str) -> Vec<String> {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| left_to_actions(line))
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
        let all = BoxRecord::query().get().await?;\n\
        let mine = Job::query().filter(Job::user_id.eq(user.id)).get().await?;\n\
        if user.id == record.user_id {\n\
        if user.id != archive.user_id {\n\
        let kind = JobKind::Launch;\n\
        let job = jobs::visible(source, &user, id).await?;\n";

    let found = violations(handler);

    assert_eq!(found.len(), 11, "{found:#?}");
    assert!(!found.iter().any(|line| line.contains("JobKind")), "{found:#?}");
    assert!(found[0].starts_with("1: "), "{found:#?}");
    assert!(!found.iter().any(|line| line.contains("comment")), "{found:#?}");
    assert!(!found.iter().any(|line| line.contains("jobs::visible")), "{found:#?}");
}
