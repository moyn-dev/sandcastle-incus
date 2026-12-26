//! The Keep job (#613, ADR-0008 decisions 24 to 28). `sc` is a stand-in script that lists the
//! Box and runs the command of `sc connect -q <box> -- <command>` with bash in a home directory
//! of its own, where a test makes real git repositories under `~/link`. `KITCHEN_GIT_BIN` is
//! `tests/fixtures/stand-in-git.sh`, which records its arguments and the names of its
//! environment and runs the real `git` for everything but a push, so the bundle checks are
//! real. GitHub is simulated, except in the one test of a real push, where it is
//! `client::fake()`.

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use app::actions::box_keep;
use app::actions::github::GitRef;
use app::actions::given_secrets;
use app::models::{BoxRecord, GivenFrom, Job, JobKind, JobLine, JobState, KeptRefs, User};
use laravel::http::client;
use laravel::model::{create, update};
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::json;
use support::github_app::*;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-x-abc";
const BOX_KEY: &str = "sk-link-proxy-key-of-the-link-boxes-0123456789";
const READ_SECRET: &str = "kitchen_read_TheBoxsReadSecret0123456789abcdefghij";
const KEPT_ID: u64 = 8100;

const STAND_IN_SC: &str = r#"#!/bin/bash
here=$(dirname "$0")
echo "$*" >> "$here/calls"
if [ "$1" = ls ]; then cat "$here/listing.json"; exit 0; fi
[ "$1 $2 $3 $4" = "connect -q /sc/acme/boxes/bob-x-abc --" ] || { echo "wrong arguments: $*" >&2; exit 2; }
[ -e "$here/stall" ] && sleep 20
case "$5" in
cat*keep.bundle) [ -e "$here/huge" ] && { head -c 300000000 /dev/zero; exit 0; } ;;
esac
HOME="$here/home" bash -c "$5" || exit 1
"#;

fn stand_in() -> PathBuf {
    std::env::temp_dir().join(format!("kitchen-keep-{}", std::process::id()))
}

fn link() -> PathBuf {
    stand_in().join("home/link")
}

fn list_box_as(state: &str) {
    let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [
        { "name": BOX, "kind": "machine", "state": state, "privateIP": "10.0.0.5" },
    ] }] });
    std::fs::write(stand_in().join("listing.json"), listing.to_string()).unwrap();
}

fn prepared() -> PathBuf {
    let dir = stand_in();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(link()).unwrap();
    let sc = dir.join("sc");
    std::fs::write(&sc, STAND_IN_SC).unwrap();
    std::fs::set_permissions(&sc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let git = dir.join("git");
    std::os::unix::fs::symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stand-in-git.sh"),
        &git,
    )
    .unwrap();
    list_box_as("running");

    dir
}

fn envs(dir: &Path) -> Vec<(&'static str, String)> {
    vec![
        ("KITCHEN_GITHUB_ORG", "moyn-dev".to_owned()),
        ("KITCHEN_SC_BIN", dir.join("sc").to_string_lossy().into_owned()),
        ("KITCHEN_GIT_BIN", dir.join("git").to_string_lossy().into_owned()),
        ("KITCHEN_LAUNCH_PROJECT", PROJECT.to_owned()),
        ("KITCHEN_LINK_PROXY_API_KEY", BOX_KEY.to_owned()),
    ]
}

fn kitchen() -> Application {
    let dir = prepared();
    let mut envs = envs(&dir);
    envs.push(("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN.to_owned()));

    app::testing::configure().with_envs(envs).create()
}

fn github_kitchen() -> Application {
    let dir = prepared();

    app::testing::configure().with_envs(envs(&dir)).create()
}

/// The real git, as the agent on the Box would run it.
fn git(dir: &Path, arguments: &[&str]) -> String {
    let ran = Command::new("/usr/bin/git")
        .args([
            "-c",
            "user.name=Agent",
            "-c",
            "user.email=agent@example.com",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(arguments)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "git {arguments:?}: {}",
        String::from_utf8_lossy(&ran.stderr)
    );

    String::from_utf8_lossy(&ran.stdout).trim().to_owned()
}

/// A repository under `~/link/<name>` with one commit of `files`, and an untracked file left out.
fn work(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = link().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    commit(&dir, files);
    std::fs::write(dir.join("notes.txt"), "not committed").unwrap();

    dir
}

fn commit(dir: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(dir, &["add", "-A", "."]);
    git(dir, &["commit", "-q", "-m", "work"]);
}

async fn sign_in(app: &Application, extra: &[(&str, &str)]) -> TestResponse {
    let mut form = vec![
        ("token", SIMULATE_TOKEN),
        ("login", "bob"),
        ("admin", "moyn-dev/kept"),
        ("private", "moyn-dev/kept"),
        ("empty", "moyn-dev/kept"),
    ];
    for (name, value) in extra {
        form.retain(|(known, _)| known != name);
        form.push((name, value));
    }
    let signed_in = app.post("/auth/simulate").form(form).await;
    signed_in.assert_redirect();

    signed_in
}

async fn link_box(user_id: u64) -> laravel::Result<BoxRecord> {
    create!(BoxRecord {
        machine: BOX,
        user_id: user_id,
        owner: "",
        repo: "",
        kind: "link",
        branch: "",
        launched_at: laravel::now(),
        link_url: Some("https://x.com/i/status/1870000000000000020".to_owned()),
    })
    .await
}

/// Bob, signed in to simulated GitHub, keeps his Link Box through the sheet. The queue is faked,
/// so the test runs the job's attempts itself.
async fn started(app: &Application) -> laravel::Result<(Job, BoxRecord)> {
    let _queue = queue::fake();
    let bob = sign_in(app, &[]).await;
    let user = User::first_where(User::login.eq("bob")).await?.expect("bob");
    let record = link_box(user.id).await?;
    app.post(&format!("/boxes/{BOX}/keeps"))
        .with_cookies_from(&bob)
        .form([("repository", "moyn-dev/kept")])
        .await
        .assert_redirect();
    let job = Job::first_where(Job::machine.eq(BOX)).await?.expect("a Keep job");

    Ok((job, record))
}

async fn ran(job: &Job) -> laravel::Result<Job> {
    box_keep::run(job.clone(), None).await?;

    Ok(Job::find(job.id).await?.expect("the job"))
}

async fn log_of(job: &Job) -> laravel::Result<String> {
    let lines = JobLine::query()
        .filter(JobLine::job_id.eq(job.id))
        .order_by(JobLine::id.asc())
        .get()
        .await?;

    Ok(lines.into_iter().map(|line| line.text).collect::<Vec<_>>().join("\n"))
}

fn calls(name: &str) -> String {
    std::fs::read_to_string(stand_in().join(name)).unwrap_or_default()
}

fn failure(job: &Job) -> &str {
    assert_eq!(job.state, JobState::Failed, "the job did not fail: {job:?}");
    job.failure.as_deref().unwrap_or_default()
}

#[laravel::test(app = kitchen)]
async fn a_keep_job_keeps_its_repository_and_refs_on_its_row(_app: Application) -> laravel::Result<()> {
    let bob = User::factory().create().await?;
    let job = create!(Job {
        kind: JobKind::Keep,
        machine: "bob-x-abc",
        user_id: bob.id,
        owner: "",
        repo: "",
        state: JobState::Queued,
        kept_repository_id: Some(8100_u64),
        kept_repository: Some("moyn-dev/kept".to_owned()),
    })
    .await?;
    assert_eq!(job.kept_refs, None);

    let refs = KeptRefs(vec![GitRef {
        name: "refs/heads/main".to_owned(),
        object: "1111111111111111111111111111111111111111".to_owned(),
    }]);
    update!(Job::query().filter(Job::id.eq(job.id)) { kept_refs: Some(refs.clone()) }).await?;

    let read = Job::find(job.id).await?.expect("the job");
    assert_eq!(read.kind, JobKind::Keep);
    assert_eq!(read.kept_repository_id, Some(8100));
    assert_eq!(read.kept_repository.as_deref(), Some("moyn-dev/kept"));
    assert_eq!(read.kept_refs, Some(refs));

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_simulated_keep_verifies_the_work_and_pushes_nothing(app: Application) -> laravel::Result<()> {
    let dir = work("app", &[("README.md", "# the work\n")]);
    git(&dir, &["tag", "-a", "v1", "-m", "first"]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let (job, _) = started(&app).await?;

    let job = ran(&job).await?;

    assert_eq!(job.state, JobState::Done, "{:?}\n{}", job.failure, log_of(&job).await?);
    let refs = job.kept_refs.clone().expect("kept refs").0;
    assert!(refs.contains(&GitRef {
        name: "refs/heads/main".to_owned(),
        object: head
    }));
    assert!(refs.iter().any(|kept| kept.name == "refs/tags/v1"));
    let log = log_of(&job).await?;
    assert!(log.contains("simulated GitHub: not pushed"), "{log}");
    assert!(
        log.contains("Kept in https://github.com/moyn-dev/kept: the branch main and 1 tag."),
        "{log}"
    );
    assert!(log.contains("1 uncommitted paths on the Box were left out."), "{log}");
    assert!(log.contains("Bundled ~/link/app"), "{log}");
    assert!(!calls("calls").lines().any(|call| call.contains(" push ")));
    assert!(!stand_in().join("home/.kitchen-setup/keep.bundle").exists());
    // Every git the Kitchen ran saw the cleared environment and nothing of the Kitchen's.
    let names: std::collections::BTreeSet<String> = calls("env").lines().map(str::to_owned).collect();
    for name in names {
        assert!(
            [
                "HOME",
                "GIT_CONFIG_GLOBAL",
                "GIT_CONFIG_NOSYSTEM",
                "GIT_TERMINAL_PROMPT",
                "GIT_CONFIG_COUNT"
            ]
            .contains(&name.as_str())
                || name.starts_with("GIT_CONFIG_KEY_")
                || name.starts_with("GIT_CONFIG_VALUE_"),
            "git got {name}"
        );
    }

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_second_attempt_after_the_push_ends_done_without_pushing_again(app: Application) -> laravel::Result<()> {
    work("app", &[("README.md", "# the work\n")]);
    let (job, _) = started(&app).await?;
    let first = ran(&job).await?;
    assert_eq!(first.state, JobState::Done);
    // The worker died after the push: the job is running again, with its refs on its row.
    update!(Job::query().filter(Job::id.eq(job.id)) {
        state: JobState::Running,
        ended_at: None::<laravel::time::Timestamp>,
    })
    .await?;
    let connects = calls("calls")
        .lines()
        .filter(|call| call.starts_with("connect"))
        .count();

    let again = ran(&first).await?;

    assert_eq!(again.state, JobState::Done);
    let log = log_of(&again).await?;
    assert!(
        log.contains("An earlier attempt of this Keep pushed the branch main."),
        "{log}"
    );
    assert_eq!(
        calls("calls")
            .lines()
            .filter(|call| call.starts_with("connect"))
            .count(),
        connects,
        "the second attempt reached the Box"
    );

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_repository_that_is_no_longer_empty_is_not_pushed_to(app: Application) -> laravel::Result<()> {
    work("app", &[("README.md", "# the work\n")]);
    let (job, _) = started(&app).await?;
    // Someone pushed a branch since the sheet's checks.
    sign_in(&app, &[("empty", "")]).await;

    let job = ran(&job).await?;

    assert_eq!(
        failure(&job),
        "moyn-dev/kept is no longer empty, so nothing was pushed. Keep into a new empty repository."
    );
    assert!(!calls("calls").lines().any(|call| call.starts_with("connect")));

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn work_whose_history_touches_workflow_files_is_refused(app: Application) -> laravel::Result<()> {
    let dir = work("app", &[(".github/workflows/ci.yml", "on: push\n")]);
    std::fs::remove_dir_all(dir.join(".github")).unwrap();
    commit(&dir, &[("README.md", "# no workflows now\n")]);
    let (job, _) = started(&app).await?;

    let job = ran(&job).await?;

    let failed = failure(&job);
    assert!(
        failed.starts_with("The work's history touches .github/workflows/ (.github/workflows/ci.yml)"),
        "{failed}"
    );
    assert!(failed.contains("with a fresh history"), "{failed}");
    assert_eq!(job.kept_refs, None);

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn work_that_holds_a_secret_of_the_box_is_refused(app: Application) -> laravel::Result<()> {
    work(
        "app",
        &[("config.sh", &format!("export KITCHEN_READ_SECRET='{READ_SECRET}'\n"))],
    );
    let (job, record) = started(&app).await?;
    given_secrets::remember(BOX, record.created_at, GivenFrom::Stored, &[READ_SECRET.to_owned()]).await?;

    let job = ran(&job).await?;

    assert_eq!(
        failure(&job),
        "The work holds a secret of this Box, so nothing was pushed. Ask the agent to remove it from the history."
    );
    assert!(!log_of(&job).await?.contains(READ_SECRET));
    assert_eq!(job.kept_refs, None);

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn the_link_proxy_key_is_a_secret_of_every_link_box(app: Application) -> laravel::Result<()> {
    work("app", &[("notes.md", &format!("key: {BOX_KEY}\n"))]);
    let (job, _) = started(&app).await?;

    let job = ran(&job).await?;

    assert!(failure(&job).starts_with("The work holds a secret of this Box"));

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_bundle_past_the_limit_is_not_fetched_whole(app: Application) -> laravel::Result<()> {
    work("app", &[("README.md", "# the work\n")]);
    let (job, _) = started(&app).await?;
    std::fs::write(stand_in().join("huge"), "").unwrap();

    let job = ran(&job).await?;

    assert_eq!(
        failure(&job),
        "The bundle is larger than 256 MiB, so nothing was pushed."
    );
    assert!(!stand_in().join("home/.kitchen-setup/keep.bundle").exists());

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_box_that_stopped_since_the_sheet_is_not_started_again(app: Application) -> laravel::Result<()> {
    work("app", &[("README.md", "# the work\n")]);
    let (job, _) = started(&app).await?;
    list_box_as("stopped");

    let job = ran(&job).await?;

    assert_eq!(
        failure(&job),
        "The Box is not running. Keep reads from the running Box: start it first."
    );
    assert!(!calls("calls").lines().any(|call| call.starts_with("connect")));

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn several_working_trees_are_listed_for_the_person_to_choose(app: Application) -> laravel::Result<()> {
    work("one", &[("a.txt", "a\n")]);
    work("two/deep", &[("b.txt", "b\n")]);
    let (job, _) = started(&app).await?;

    let job = ran(&job).await?;

    assert_eq!(
        failure(&job),
        "Several git working trees are under ~/link: one, two/deep. Name one in the sheet's directory field."
    );

    Ok(())
}

#[laravel::test(app = kitchen)]
async fn a_phase_past_its_deadline_ends_the_job_with_its_sentence(app: Application) -> laravel::Result<()> {
    work("app", &[("README.md", "# the work\n")]);
    let (job, _) = started(&app).await?;
    std::fs::write(stand_in().join("stall"), "").unwrap();
    box_keep::set_minute(1);

    let ended = ran(&job).await;
    box_keep::set_minute(60);
    let job = ended?;

    assert_eq!(
        failure(&job),
        "The bundle phase did not finish in 3 minutes, so nothing was pushed. Keep again."
    );

    Ok(())
}

/// GitHub as the push phase meets it: the App mints for the one id, the repository is private and
/// empty, and Bob administers it.
fn github() -> client::HttpFake {
    let empty = || {
        client::response()
            .status(409)
            .json(json!({ "message": "Git Repository is empty." }))
    };
    client::fake()
        .with(MINT_PATH, mints_among(&[(KEPT_ID, "moyn-dev/kept")]))
        .with(
            &format!("api.github.com/repositories/{KEPT_ID}"),
            client::response().json(json!({ "id": KEPT_ID, "full_name": "moyn-dev/kept", "created_at": "2026-12-26T00:00:00Z", "private": true })),
        )
        .with("api.github.com/repos/moyn-dev/kept/git/matching-refs/heads", empty())
        .with("api.github.com/repos/moyn-dev/kept/git/matching-refs/tags", empty())
        .with(
            "api.github.com/repos/moyn-dev/kept/collaborators/bob/permission",
            client::response().json(may("admin", "bob", 1001)),
        )
        .prevent_stray_requests()
}

#[laravel::test(app = github_kitchen)]
async fn the_push_gets_the_write_token_through_the_environment_alone(_app: Application) -> laravel::Result<()> {
    let http = github();
    installed(granted()).await?;
    let dir = work("app", &[("README.md", "# the work\n")]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let bob = create!(User::factory() {
        login: "bob",
        github_id: 1001_u64,
        membership_confirmed_at: laravel::now(),
    })
    .await?;
    let record = link_box(bob.id).await?;
    let job = create!(Job {
        kind: JobKind::Keep,
        machine: BOX,
        box_id: Some(record.id),
        user_id: bob.id,
        owner: "",
        repo: "",
        state: JobState::Queued,
        launcher_alone: true,
        kept_repository_id: Some(KEPT_ID),
        kept_repository: Some("moyn-dev/kept".to_owned()),
    })
    .await?;

    let job = ran(&job).await?;

    let log = log_of(&job).await?;
    assert_eq!(job.state, JobState::Done, "{:?}\n{log}", job.failure);
    let pushes: Vec<String> = calls("calls")
        .lines()
        .filter(|call| call.contains(" push "))
        .map(str::to_owned)
        .collect();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert!(
        pushes[0].ends_with(&format!(
            "push --atomic --quiet --force-with-lease=refs/heads/main: https://github.com/moyn-dev/kept.git refs/heads/main:refs/heads/main"
        )),
        "{}",
        pushes[0]
    );
    let basic = base64_of(&format!("x-access-token:{BOX_TOKEN}"));
    for (what, text) in [("arguments", calls("calls")), ("log", log.clone())] {
        assert!(!text.contains(BOX_TOKEN), "the token is in the {what}");
        assert!(!text.contains(&basic), "the Basic value is in the {what}");
    }
    assert!(log.contains("remote: we were sent"), "{log}");
    assert!(
        log.contains("Kept in https://github.com/moyn-dev/kept: the branch main."),
        "{log}"
    );
    assert_eq!(
        job.kept_refs,
        Some(KeptRefs(vec![GitRef {
            name: "refs/heads/main".to_owned(),
            object: head
        }]))
    );
    http.assert_sent(|request| is_box_mint(request, KEPT_ID, &json!({ "contents": "write", "metadata": "read" })));
    http.assert_sent(|request| is_box_mint(request, KEPT_ID, &json!({ "contents": "read", "metadata": "read" })));

    Ok(())
}

fn base64_of(text: &str) -> String {
    use base64::Engine as _;

    base64::engine::general_purpose::STANDARD.encode(text)
}
