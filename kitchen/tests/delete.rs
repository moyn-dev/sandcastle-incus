use std::io;
use std::sync::{Arc, Mutex};

use app::actions::archives;
use app::actions::visibility::Viewer;
use app::jobs::DeleteBox;
use app::models::{Archive, BoxRecord, Job, JobKind, JobLine, JobState, T3Hub, User, Work};
use laravel::auth::social::Token;
use laravel::http::client;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::storage::{self, FakeDisk};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const SESSION: &str = "0b9c-session";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

async fn sign_in(app: &Application, login: &str, read: Option<&str>) -> TestResponse {
    let mut form = vec![("token", SIMULATE_TOKEN), ("login", login)];
    if let Some(read) = read {
        form.push(("read", read));
    }
    app.post("/auth/simulate").form(form).await
}

/// Bob launched a Box for moyn-dev/kitchen#7. Carol can read the repository; Dave cannot.
async fn people(app: &Application) -> laravel::Result<(TestResponse, TestResponse, TestResponse)> {
    let bob = sign_in(app, "bob", Some("moyn-dev/kitchen")).await;
    let carol = sign_in(app, "carol", Some("moyn-dev/kitchen")).await;
    let dave = sign_in(app, "dave", None).await;
    let launcher = User::first_where(User::login.eq("bob")).await?.expect("bob signed in");
    create!(BoxRecord {
        machine: BOX,
        user_id: launcher.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        title: "Delete a Box",
        launched_at: laravel::now(),
    })
    .await?;

    Ok((bob, carol, dave))
}

/// What the subagent's session in `box_tar` holds and no page may show.
const LEAKED_TOKEN: &str = "ghp_0123456789abcdefghijABCDEFGHIJ0123";
const LEAKED_ADDRESS: &str = "10.20.30.40";

/// A tar of agent sessions as a Box packs it.
fn box_tar() -> Vec<u8> {
    let prompt =
        json!({"type": "user", "timestamp": "2026-12-04T10:00:00Z", "message": {"content": "Fix the archive"}});
    let call = json!({"type": "assistant", "timestamp": "2026-12-04T10:00:05Z", "message": {"content": [
        {"type": "tool_use", "id": "call-1", "name": "Bash", "input": {"command": "cargo test"}}
    ]}});
    let result = json!({"type": "user", "timestamp": "2026-12-04T10:00:09Z", "message": {"content": [
        {"type": "tool_result", "tool_use_id": "call-1", "content": "test result: ok"}
    ]}});
    let transcript = format!("{prompt}\n{call}\n{result}\n");
    let subagent = json!({"type": "user", "timestamp": "2026-12-04T10:01:00Z", "message": {
        "content": format!("Deploy with {LEAKED_TOKEN} to {LEAKED_ADDRESS}")
    }});

    let mut tar = tar::Builder::new(Vec::new());
    for (path, data, mtime) in [
        (
            format!(".claude/projects/-home-bob-kitchen/{SESSION}.jsonl"),
            transcript.as_bytes(),
            1_800_000_000,
        ),
        (
            format!(".claude/projects/-home-bob-kitchen/{SESSION}/subagents/agent-1.jsonl"),
            subagent.to_string().as_bytes(),
            1_800_000_100,
        ),
        (
            ".codex/sessions/2026/12/04/rollout.jsonl".to_owned(),
            b"{}\n".as_slice(),
            1_800_000_000,
        ),
        (
            ".t3/userdata/statev2.sqlite".to_owned(),
            b"SQLite format 3\0".as_slice(),
            1_800_000_000,
        ),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(mtime);
        header.set_cksum();
        tar.append_data(&mut header, path, data).unwrap();
    }
    tar.into_inner().unwrap()
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The Launch Project as `sc` shows it: each Machine with its state.
#[derive(Clone, Default)]
struct Project(Arc<Mutex<Vec<(String, &'static str)>>>);

impl Project {
    fn with(state: &'static str) -> Self {
        Self(Arc::new(Mutex::new(vec![(BOX.to_owned(), state)])))
    }

    fn listing(&self) -> String {
        let entries: Vec<Value> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|(name, state)| json!({ "name": name, "kind": "machine", "state": state, "privateIP": "10.0.0.5" }))
            .collect();
        json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
    }

    fn set(&self, state: &'static str) {
        for machine in self.0.lock().unwrap().iter_mut() {
            machine.1 = state;
        }
    }

    fn state(&self) -> Option<&'static str> {
        self.0.lock().unwrap().first().map(|machine| machine.1)
    }
}

/// What the fake Box does: what it says it packed, what `cat` sends, what its git says.
struct OnBox {
    packed: String,
    sent: Vec<u8>,
    work: &'static str,
}

impl OnBox {
    fn honest() -> Self {
        let tar = box_tar();
        Self {
            packed: format!("{} {}\n", sha256(&tar), tar.len()),
            sent: tar,
            work: "Work: clean\n",
        }
    }
}

/// A fake `sc` for the Launch Project, with `failing` commands failing to start, as when the
/// worker is killed in them.
fn sc(project: &Project, on_box: OnBox, failing: &[&str]) -> ProcessFake {
    let mut fake = process::fake();
    for pattern in failing {
        fake = fake.with(pattern, process::result().failed_to_start(io::ErrorKind::Other));
    }
    let (listed, started, stopped, deleted) = (project.clone(), project.clone(), project.clone(), project.clone());
    let OnBox { packed, sent, work } = on_box;

    fake.with("sc ls --json *", move |_: &Invocation| {
        process::result().output(listed.listing())
    })
    .with("sc start *", move |_: &Invocation| {
        started.set("running");
        process::result()
    })
    .with("sc stop *", move |_: &Invocation| {
        stopped.set("stopped");
        process::result()
    })
    .with("sc delete *", move |_: &Invocation| {
        deleted.0.lock().unwrap().clear();
        process::result().output("Deleted.\n")
    })
    .with(format!("sc connect -q {PROJECT}/{BOX} -- true").as_str(), "")
    .with("sc connect -q *bash -s*", move |invocation: &Invocation| {
        let script = String::from_utf8_lossy(invocation.input().unwrap_or_default()).into_owned();
        if script.contains("kitchen-archive.tar") {
            process::result().output(format!("Creating archive\n{packed}"))
        } else {
            process::result().output(work)
        }
    })
    .with("sc connect -q *cat ~/.kitchen-archive.tar*", move |_: &Invocation| {
        process::result()
            .output(sent.clone())
            .error_output("Connecting to bob-kitchen-7\n")
    })
    .with("sc connect -q *rm -f ~/.kitchen-archive.tar*", "")
    .prevent_stray_processes()
}

fn ran(processes: &ProcessFake, part: &str) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains(part))
        .count()
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

async fn stored_tar(disk: &FakeDisk, archive: &Archive) -> laravel::Result<Vec<u8>> {
    let compressed = disk.get_with_limit(&archive.path(), 64 << 20).await?;

    Ok(zstd::decode_all(&compressed[..])?)
}

async fn files(disk: &FakeDisk) -> laravel::Result<Vec<String>> {
    use laravel::stream::TryStreamExt;

    let mut found: Vec<String> = disk.all_files("archives").try_collect().await?;
    found.sort();

    Ok(found)
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_deletes_a_box_after_its_sessions_are_archived(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("stopped");
    let processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    let box_id = format!("B-{}", record.id);

    let deleted = app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    let job = Job::query().first().await?.expect("a delete job");
    deleted.assert_redirect_to(format!("/jobs/{}", job.id));
    assert_eq!(
        (job.kind, job.state),
        (JobKind::Delete, JobState::Done),
        "{}",
        stored_log().await?
    );
    let order: Vec<String> = processes.ran().iter().map(|p| p.command().to_owned()).collect();
    let position = |part: &str| {
        order
            .iter()
            .position(|command| command.contains(part))
            .unwrap_or_else(|| panic!("{part} did not run: {order:?}"))
    };
    assert!(position("sc start") < position("bash -s"));
    assert!(position("bash -s") < position("cat ~/.kitchen-archive.tar"));
    assert!(position("cat ~/.kitchen-archive.tar") < position("sc delete"));
    processes.assert_ran(format!("sc delete {PROJECT}/{BOX} --yes").as_str());
    assert_eq!(project.state(), None);

    app.assert_database_count("boxes", 0).await;
    let archive = Archive::query().first().await?.expect("an archive");
    assert!(archive.deleted_at.is_some());
    assert_eq!(
        (archive.machine.as_str(), archive.title.as_deref()),
        (BOX, Some("Delete a Box"))
    );
    // The Box's ID outlives its record (#421).
    assert_eq!(archive.box_id, Some(record.id));
    app.get("/?view=deleted")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("archives.0.box_id", box_id.as_str())
        .etc();
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("archive.box_id", box_id.as_str())
        .etc();
    assert!(archive.file.starts_with(&format!("{BOX}-")) && archive.file.ends_with(".tar.zst"));
    assert_eq!(stored_tar(&disk, &archive).await?, box_tar());
    assert_eq!(files(&disk).await?, [archive.path()]);

    app.get(format!("/jobs/{}", job.id))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("job.kind", "delete")
        .equals("job.state", "done")
        .equals("job.box_id", box_id.as_str())
        .has_count("phases", 6)
        .etc();

    Ok(())
}

/// Bob's T3 hub `bob-hub-1`, running beside the Box (#445).
async fn bobs_running_hub(project: &Project) -> laravel::Result<()> {
    project.0.lock().unwrap().push(("bob-hub-1".to_owned(), "running"));
    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob");
    let hub = create!(BoxRecord {
        machine: "bob-hub-1",
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "repo",
        branch: "main",
        title: "Hub",
        launched_at: laravel::now(),
        personal_jot: true,
    })
    .await?;
    create!(T3Hub {
        user_id: bob.id,
        box_id: hub.id,
    })
    .await?;
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_t3_hub_that_does_not_answer_holds_up_no_delete(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let project = Project::with("stopped");
    let processes = sc(
        &project,
        OnBox::honest(),
        &["sc connect -q *t3 environment list --json*"],
    );
    let (bob, _, _) = people(&app).await?;
    bobs_running_hub(&project).await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    let job = Job::query().first().await?.expect("a delete job");
    let log = stored_log().await?;
    assert_eq!(job.state, JobState::Done, "{log}");
    assert!(log.contains("!! the T3 hub did not unlink the Box: "), "{log}");
    assert_eq!(ran(&processes, "t3 environment list"), 1);
    assert_eq!(ran(&processes, "sc delete"), 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_t3_hub_the_delete_cannot_read_holds_up_no_delete(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let project = Project::with("stopped");
    let processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    laravel::db::query!("DROP TABLE t3_hubs").statement().await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    let job = Job::query().first().await?.expect("a delete job");
    let log = stored_log().await?;
    assert_eq!(job.state, JobState::Done, "{log}");
    assert!(log.contains("!! the T3 hub did not unlink the Box: "), "{log}");
    assert_eq!(ran(&processes, "sc delete"), 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn only_the_launcher_deletes_or_stops_a_box(app: Application) -> laravel::Result<()> {
    let project = Project::with("running");
    let processes = sc(&project, OnBox::honest(), &[]);
    let (_, carol, dave) = people(&app).await?;

    app.delete(format!("/boxes/{BOX}"))
        .with_cookies_from(&carol)
        .await
        .assert_forbidden();
    app.post(format!("/boxes/{BOX}/stop"))
        .with_cookies_from(&carol)
        .await
        .assert_forbidden();
    app.delete(format!("/boxes/{BOX}"))
        .with_cookies_from(&dave)
        .await
        .assert_not_found();
    app.post(format!("/boxes/{BOX}/stop"))
        .with_cookies_from(&dave)
        .await
        .assert_not_found();
    app.delete("/boxes/nobody-kitchen-1")
        .with_cookies_from(&carol)
        .await
        .assert_not_found();
    app.delete(format!("/boxes/{BOX}")).await.assert_redirect_to("/");

    processes.assert_nothing_ran();
    app.assert_database_count("box_jobs", 0).await;
    app.assert_database_count("boxes", 1).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_archive_that_does_not_match_what_the_box_packed_leaves_the_box(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let mut on_box = OnBox::honest();
    on_box.sent.truncate(on_box.sent.len() - 512);
    let processes = sc(&project, on_box, &[]);
    let (bob, _, _) = people(&app).await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    let job = Job::query().first().await?.expect("a delete job");
    assert_eq!(job.state, JobState::Failed);
    assert!(
        job.failure.as_deref().unwrap_or_default().contains("The Box stays"),
        "{job:?}"
    );
    assert_eq!(ran(&processes, "cat ~/.kitchen-archive.tar"), 3);
    assert_eq!(ran(&processes, "sc delete"), 0);
    assert_eq!(project.state(), Some("running"));
    app.assert_database_count("boxes", 1).await;
    app.assert_database_count("archives", 0).await;
    assert_eq!(files(&disk).await?, Vec::<String>::new());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_cannot_pack_or_names_no_archive_is_not_deleted(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let (bob, _, _) = people(&app).await?;

    for packed in ["", "not a checksum 12\n"] {
        let project = Project::with("running");
        let on_box = OnBox {
            packed: packed.to_owned(),
            ..OnBox::honest()
        };
        let processes = sc(&project, on_box, &[]);

        app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

        let job = Job::query()
            .order_by(Job::id.desc())
            .first()
            .await?
            .expect("a delete job");
        assert_eq!(job.state, JobState::Failed);
        assert_eq!(ran(&processes, "cat ~/.kitchen-archive.tar"), 0);
        assert_eq!(ran(&processes, "sc delete"), 0);
        app.assert_database_count("boxes", 1).await;
    }

    Ok(())
}

/// The job as the queue holds it, after `POST` claimed the Box and the worker began it.
async fn interrupted_job() -> laravel::Result<Job> {
    let launcher = User::first_where(User::login.eq("bob")).await?.expect("bob");
    let job = create!(Job {
        kind: JobKind::Delete,
        machine: BOX,
        user_id: launcher.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Running,
    })
    .await?;

    Ok(Job {
        state: JobState::Queued,
        ..job
    })
}

async fn assert_deleted_once(disk: &FakeDisk, project: &Project) -> laravel::Result<()> {
    assert_eq!(project.state(), None);
    assert_eq!(BoxRecord::query().count().await?, 0);
    let archives = Archive::query().get().await?;
    assert_eq!(archives.len(), 1, "{archives:?}");
    assert!(archives[0].deleted_at.is_some());
    assert_eq!(stored_tar(disk, &archives[0]).await?, box_tar());
    assert_eq!(files(disk).await?, [archives[0].path()]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_delete_interrupted_in_any_step_converges_when_it_runs_again(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    for (step, failing) in [
        ("start", "sc start *"),
        ("pack", "sc connect -q *bash -s*"),
        ("delete", "sc delete *"),
    ] {
        let project = Project::with("stopped");
        let _ = people(&app).await?;
        let job = interrupted_job().await?;

        let first = sc(&project, OnBox::honest(), &[failing]);
        app.job(DeleteBox { job: job.clone() }).await.assert_failed();
        drop(first);
        assert_eq!(
            BoxRecord::query().count().await?,
            1,
            "{step}: the Box went before its delete finished"
        );

        // What a worker killed while fetching leaves behind.
        disk.put("archives/partial/bob-kitchen-7.tar.zst", "cut off").await?;
        let processes = sc(&project, OnBox::honest(), &[]);
        app.job(DeleteBox { job: job.clone() })
            .attempt(2)
            .await
            .assert_succeeded();

        let ended = Job::find_or_fail(job.id).await?;
        assert_eq!(ended.state, JobState::Done, "{step}: {}", stored_log().await?);
        assert_deleted_once(&disk, &project).await?;
        assert!(ran(&processes, "sc delete") <= 1, "{step}");

        Job::query().delete().await?;
        Archive::query().delete().await?;
        User::query().delete().await?;
        disk.delete_directory("archives").await?;
    }

    Ok(())
}

/// The first attempt kept a verified archive and was cut before `sc delete`. The second attempt
/// packs again, and what it fetches is not what the Box packed.
#[laravel::test(app = simulated_app)]
async fn a_second_attempt_does_not_delete_on_the_archive_the_first_one_kept(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _ = people(&app).await?;
    let job = interrupted_job().await?;
    {
        let _first = sc(&project, OnBox::honest(), &["sc delete *"]);
        app.job(DeleteBox { job: job.clone() }).await.assert_failed();
    }
    let kept = Archive::query().first().await?.expect("the first attempt's archive");
    assert!(kept.deleted_at.is_none());

    let mut on_box = OnBox::honest();
    on_box.sent.truncate(on_box.sent.len() - 512);
    let processes = sc(&project, on_box, &[]);
    app.job(DeleteBox { job: job.clone() })
        .attempt(2)
        .await
        .assert_succeeded();

    assert_eq!(ran(&processes, "sc delete"), 0, "{}", stored_log().await?);
    assert_eq!(project.state(), Some("running"));
    app.assert_database_count("boxes", 1).await;
    let ended = Job::find_or_fail(job.id).await?;
    assert_eq!(ended.state, JobState::Failed);
    assert!(
        ended.failure.as_deref().unwrap_or_default().contains("The Box stays"),
        "{ended:?}"
    );
    // The archive of the first attempt is whole and not shown: its Box still exists.
    let archives = Archive::query().get().await?;
    assert_eq!(archives.len(), 1);
    assert!(archives[0].deleted_at.is_none());
    assert_eq!(stored_tar(&disk, &archives[0]).await?, box_tar());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_delete_whose_machine_went_after_archiving_finishes_with_that_archive(
    app: Application,
) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let (_, _, _) = people(&app).await?;
    let job = interrupted_job().await?;

    // An earlier run kept the archive, Sandcastle deleted the Machine, and the worker died.
    let project = Project::with("running");
    {
        let _first = sc(&project, OnBox::honest(), &["sc delete *"]);
        app.job(DeleteBox { job: job.clone() }).await;
    }
    project.0.lock().unwrap().clear();
    disk.put(
        "archives/partial/bob-kitchen-7.tar.zst",
        "left by a fetch that was cut off",
    )
    .await?;

    let processes = sc(&project, OnBox::honest(), &[]);
    app.job(DeleteBox { job: job.clone() })
        .attempt(2)
        .await
        .assert_succeeded();

    assert_eq!(ran(&processes, "sc connect"), 0);
    let archive = Archive::query().first().await?.expect("the archive");
    assert!(archive.deleted_at.is_some());
    assert_eq!(stored_tar(&disk, &archive).await?, box_tar());
    app.assert_database_count("boxes", 0).await;
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Done);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn readers_read_the_archive_writers_download_it_and_others_find_none(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, carol, dave) = people(&app).await?;
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;
    let archive = Archive::query().first().await?.expect("an archive");

    for reader in [&bob, &carol] {
        app.get("/?view=deleted")
            .with_cookies_from(reader)
            .await
            .assert_inertia()
            .component("Dashboard")
            .has_count("archives", 1)
            .equals("archives.0.id", archive.id)
            .equals("archives.0.machine", BOX)
            .equals("archives.0.login", "bob")
            .etc();

        app.get(format!("/archives/{}", archive.id))
            .with_cookies_from(reader)
            .await
            .assert_ok()
            .assert_inertia()
            .component("Archives/Show")
            .equals("archive.file", archive.file.as_str())
            .has_count("sessions", 2)
            .equals("sessions.0.id", SESSION)
            .equals("sessions.0.subagent", false)
            .equals("sessions.1.id", "agent-1")
            .equals("sessions.1.subagent", true)
            .etc();
    }

    let page = app
        .get(format!("/archives/{}/sessions/{SESSION}", archive.id))
        .with_cookies_from(&carol)
        .await;
    page.assert_ok()
        .assert_inertia()
        .component("Archives/Session")
        .equals("clipped", false)
        .has_count("entries", 3)
        .equals("entries.0.kind", "prompt")
        .equals("entries.0.text", "Fix the archive")
        .equals("entries.1.kind", "tool")
        .equals("entries.1.name", "Bash")
        .equals("entries.1.text", "cargo test")
        .equals("entries.2.kind", "result")
        .equals("entries.2.text", "test result: ok")
        .etc();

    // The download is the Box's own files, not redacted: for the launcher and for a person who
    // can write to the repository. Carol only reads it.
    let wanda = app
        .post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", "wanda"),
            ("write", "moyn-dev/kitchen"),
        ])
        .await;
    for may in [&bob, &wanda] {
        // Asked as a browser asks: the archive is compressed already and goes out as it is (#567).
        let download = app
            .get(format!("/archives/{}/download", archive.id))
            .header("accept-encoding", "gzip, br")
            .with_cookies_from(may)
            .await;
        download
            .assert_ok()
            .assert_header_missing("content-encoding")
            .assert_header("content-type", "application/zstd")
            .assert_header_contains("content-disposition", "attachment")
            .assert_header_contains("content-disposition", archive.file.as_str())
            .assert_header("content-length", archive.bytes.to_string().as_str());
    }
    assert_eq!(stored_tar(&disk, &archive).await?, box_tar());
    app.get(format!("/archives/{}/download", archive.id))
        .with_cookies_from(&carol)
        .await
        .assert_not_found();
    for (person, download) in [(&bob, true), (&wanda, true), (&carol, false)] {
        app.get("/?view=deleted")
            .with_cookies_from(person)
            .await
            .assert_inertia()
            .equals("archives.0.download", download)
            .etc();
        app.get(format!("/archives/{}", archive.id))
            .with_cookies_from(person)
            .await
            .assert_inertia()
            .equals("archive.download", download)
            .etc();
    }

    app.get("/?view=deleted")
        .with_cookies_from(&dave)
        .await
        .assert_inertia()
        .has_count("archives", 0)
        .etc();
    for path in [
        format!("/archives/{}", archive.id),
        format!("/archives/{}/download", archive.id),
        format!("/archives/{}/sessions/{SESSION}", archive.id),
    ] {
        app.get(&path).with_cookies_from(&dave).await.assert_not_found();
        app.get(&path).await.assert_redirect_to("/");
    }
    app.get(format!("/archives/{}/sessions/no-such-session", archive.id))
        .with_cookies_from(&carol)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_archived_session_is_shown_without_its_tokens_and_private_addresses(
    app: Application,
) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;
    let archive = Archive::query().first().await?.expect("an archive");

    let page = app
        .get(format!("/archives/{}/sessions/agent-1", archive.id))
        .with_cookies_from(&bob)
        .await;
    page.assert_ok()
        .assert_dont_see(LEAKED_TOKEN)
        .assert_dont_see(LEAKED_ADDRESS)
        .assert_inertia()
        .component("Archives/Session")
        .equals("entries.0.text", "Deploy with [secret] to [private address]")
        .etc();

    // The download is the Box's own files, unchanged.
    let tar = String::from_utf8_lossy(&stored_tar(&disk, &archive).await?).into_owned();
    assert!(tar.contains(LEAKED_TOKEN) && tar.contains(LEAKED_ADDRESS));

    Ok(())
}

#[laravel::test(app = ninety_day_app)]
async fn an_archive_is_removed_with_its_record_after_its_keep_time(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;
    let archive = Archive::query().first().await?.expect("an archive");

    app.travel((89 * 24).hours());
    assert_eq!(archives::expire().await?, 0);
    disk.assert_exists(&archive.path()).await;

    app.travel((2 * 24).hours());
    assert_eq!(archives::expire().await?, 1);
    disk.assert_missing(&archive.path()).await;
    app.assert_database_count("archives", 0).await;
    let bob = sign_in(&app, "bob", Some("moyn-dev/kitchen")).await;
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&bob)
        .await
        .assert_not_found();

    Ok(())
}

fn ninety_day_app() -> Application {
    days_app("90")
}

fn week_app() -> Application {
    days_app("7")
}

fn days_app(days: &str) -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
            ("KITCHEN_ARCHIVE_DAYS", days),
        ])
        .create()
}

/// A capture of the running Box (#436) becomes its archive: the same row, with the delete's file.
#[laravel::test(app = simulated_app)]
async fn the_delete_keeps_its_archive_in_the_row_of_the_boxs_capture(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    let capture = create!(Archive {
        file: format!("{BOX}-{}-capture-20261216-100000.000.tar.zst", record.id),
        machine: BOX,
        box_id: record.id,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        fingerprint: Some("a".repeat(64)),
    })
    .await?;
    // The capture holds a session the Box removed since, as Claude Code's cleanup does.
    let removed = ".claude/projects/-home-bob-kitchen/removed-since.jsonl";
    let mut older = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(3);
    header.set_mode(0o644);
    header.set_cksum();
    older.append_data(&mut header, removed, &b"{}\n"[..])?;
    disk.put(&capture.path(), zstd::encode_all(&older.into_inner()?[..], 3)?)
        .await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    app.assert_database_count("archives", 1).await;
    let archive = Archive::query().first().await?.expect("the archive");
    assert_eq!(archive.id, capture.id, "one lifetime of a Box is one archive");
    assert_ne!(archive.file, capture.file);
    assert!(archive.deleted_at.is_some());
    disk.assert_missing(&capture.path()).await;
    let stored = stored_tar(&disk, &archive).await?;
    assert_eq!(archive.tar_sha256, sha256(&stored), "the row names the stored tar");
    let mut members = Vec::new();
    for entry in tar::Archive::new(&stored[..]).entries()? {
        members.push(entry?.path()?.to_string_lossy().into_owned());
    }
    let mut on_box = Vec::new();
    for entry in tar::Archive::new(&box_tar()[..]).entries()? {
        on_box.push(entry?.path()?.to_string_lossy().into_owned());
    }
    on_box.push(removed.to_owned());
    assert_eq!(members, on_box, "the Box's files and what only the capture had");

    Ok(())
}

/// A capture whose stored file cannot be read does not hold up the delete: it is set aside as it
/// is, file included, and both it and the Box's new archive are deleted Boxes' archives at the
/// end. A row an unfinished delete kept is such a capture too, and the delete's cleanup of
/// leftover rows does not take it.
#[laravel::test(app = simulated_app)]
async fn a_capture_that_cannot_be_read_is_kept_beside_the_archive_and_the_delete_goes_on(
    app: Application,
) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    let capture = create!(Archive {
        file: format!("{BOX}-20261216-100000.tar.zst"),
        machine: BOX,
        box_id: record.id,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        bytes: 9_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 9_u64,
    })
    .await?;
    disk.put(&capture.path(), b"not a zst".to_vec()).await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    let job = Job::query().first().await?.expect("a delete job");
    assert_eq!(job.state, JobState::Done, "{job:?}");
    assert_eq!(ran(&processes, "sc delete"), 1);
    app.assert_database_count("boxes", 0).await;
    app.assert_database_count("archives", 2).await;
    let kept = Archive::find(capture.id).await?.expect("the capture, kept");
    assert_eq!(kept.file, capture.file);
    assert!(kept.unreadable.is_some() && kept.deleted_at.is_some(), "{kept:?}");
    assert_eq!(disk.get(&capture.path()).await?, "not a zst");
    let archive = Archive::query()
        .filter(Archive::id.ne(capture.id))
        .first()
        .await?
        .expect("the Box's archive");
    assert!(archive.deleted_at.is_some());
    assert_eq!(stored_tar(&disk, &archive).await?, box_tar());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_delete_keeps_another_boxs_capture_of_the_same_machine_name(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    let other = create!(Archive {
        file: format!("{BOX}-other-capture.tar.zst"),
        machine: BOX,
        box_id: record.id + 1000,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        captured_at: Some(laravel::now()),
    })
    .await?;
    disk.put(&other.path(), b"x".to_vec()).await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    app.assert_database_count("archives", 2).await;
    disk.assert_exists(&other.path()).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn without_a_keep_time_no_archive_and_no_file_is_ever_removed(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;
    let archive = Archive::query().first().await?.expect("an archive");
    disk.put("archives/nobody-recorded-this.tar.zst", b"x".to_vec()).await?;

    app.travel((3650 * 24).hours());
    assert_eq!(archives::expire().await?, 0);

    disk.assert_exists(&archive.path()).await;
    disk.assert_exists("archives/nobody-recorded-this.tar.zst").await;
    app.assert_database_count("archives", 1).await;

    Ok(())
}

#[laravel::test(app = week_app)]
async fn the_keep_time_is_the_operators(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;
    let archive = Archive::query().first().await?.expect("an archive");

    app.travel((8 * 24).hours());
    assert_eq!(archives::expire().await?, 1);
    disk.assert_missing(&archive.path()).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn stopping_notes_whether_the_work_is_all_pushed(app: Application) -> laravel::Result<()> {
    let (bob, _, _) = people(&app).await?;

    for (said, work, line) in [
        ("Work: clean\n", Work::Clean, "Work: clean. Stopped."),
        (
            "Work: not pushed\n",
            Work::NotPushed,
            "Work: not pushed, or the Box did not say. Stopped.",
        ),
        (
            "",
            Work::NotPushed,
            "Work: not pushed, or the Box did not say. Stopped.",
        ),
    ] {
        let project = Project::with("running");
        let processes = sc(
            &project,
            OnBox {
                work: said,
                ..OnBox::honest()
            },
            &[],
        );

        let stopped = app.post(format!("/boxes/{BOX}/stop")).with_cookies_from(&bob).await;

        let job = Job::query()
            .order_by(Job::id.desc())
            .first()
            .await?
            .expect("a stop job");
        stopped.assert_redirect_to(format!("/jobs/{}", job.id));
        assert_eq!((job.kind, job.state), (JobKind::Stop, JobState::Done));
        processes.assert_ran(format!("sc stop {PROJECT}/{BOX}").as_str());
        assert_eq!(project.state(), Some("stopped"));
        let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
            .await?
            .expect("the Box stays");
        assert_eq!(record.work, Some(work));
        assert!(record.work_checked_at.is_some());
        assert!(
            stored_log().await?.ends_with(&format!("{line}\n")),
            "{}",
            stored_log().await?
        );
    }

    let project = Project::with("stopped");
    let processes = sc(&project, OnBox::honest(), &[]);
    app.post(format!("/boxes/{BOX}/stop")).with_cookies_from(&bob).await;
    assert!(stored_log().await?.ends_with("stopped already\n"));
    assert_eq!(ran(&processes, "sc stop"), 0);
    assert_eq!(ran(&processes, "bash -s"), 0);

    Ok(())
}

async fn deleted_archive(user: &User, repo: &str, file: &str) -> laravel::Result<Archive> {
    create!(Archive {
        file: file,
        machine: format!("{}-{repo}-1", user.login),
        user_id: user.id,
        owner: "moyn-dev",
        repo: repo,
        kind: "issues",
        number: 1_u64,
        branch: "issues/1",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        deleted_at: laravel::now(),
    })
    .await
}

#[laravel::test(app = simulated_app)]
async fn a_github_that_does_not_answer_hides_other_peoples_archives_and_fails_nothing(
    _app: Application,
) -> laravel::Result<()> {
    let _http = client::fake().with("*", 502);
    let alice = User::factory().create().await?;
    let bob = User::factory().create().await?;
    deleted_archive(&alice, "mine", "a.tar.zst").await?;
    deleted_archive(&bob, "theirs", "b.tar.zst").await?;
    let token = Token {
        access: "ghu_alice".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    };

    let shown: Vec<String> = archives::readable_by(&mut Viewer::with_token(token, &alice))
        .await?
        .into_iter()
        .map(|(archive, _)| archive.file)
        .collect();

    assert_eq!(shown, ["a.tar.zst"]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_archive_whose_repository_is_no_name_any_more_fails_no_list(_app: Application) -> laravel::Result<()> {
    let http = client::fake().prevent_stray_requests();
    let alice = User::factory().create().await?;
    let bob = User::factory().create().await?;
    deleted_archive(&alice, "no name", "own.tar.zst").await?;
    deleted_archive(&bob, "no name", "others.tar.zst").await?;
    let token = Token {
        access: "ghu_alice".to_owned(),
        refresh: None,
        expires_at: None,
        scopes: Vec::new(),
    };

    let shown: Vec<String> = archives::readable_by(&mut Viewer::with_token(token, &alice))
        .await?
        .into_iter()
        .map(|(archive, _)| archive.file)
        .collect();

    assert_eq!(shown, ["own.tar.zst"]);
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = ninety_day_app)]
async fn a_file_without_a_record_is_removed_after_the_keep_time(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    disk.put(
        "archives/bob-kitchen-7-20261204-100000.tar.zst",
        "stored, never recorded",
    )
    .await?;
    disk.put("archives/partial/bob-kitchen-7.tar.zst", "cut off").await?;

    assert_eq!(archives::expire().await?, 0);
    app.travel((91 * 24).hours());
    assert_eq!(archives::expire().await?, 2);
    assert_eq!(files(&disk).await?, Vec::<String>::new());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_retry_after_the_delete_finished_its_archive_says_where_the_sessions_are(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let _ = people(&app).await?;
    let job = interrupted_job().await?;
    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob");
    // The first attempt deleted the Machine and showed the archive, and died before the record went.
    let file = format!("{BOX}-{}.tar.zst", job.created_at.strftime("%Y%m%d-%H%M%S"));
    deleted_archive(&bob, "kitchen", &file).await?;
    let project = Project::default();
    let _processes = sc(&project, OnBox::honest(), &[]);

    app.job(DeleteBox { job: job.clone() })
        .attempt(2)
        .await
        .assert_succeeded();

    let log = stored_log().await?;
    assert!(log.contains(&format!("its sessions are in archives/{file}")), "{log}");
    assert!(!log.contains("went with its Machine"), "{log}");
    app.assert_database_count("boxes", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_work_note_from_before_the_last_launch_is_not_shown(app: Application) -> laravel::Result<()> {
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, _, _) = people(&app).await?;
    app.post(format!("/boxes/{BOX}/stop")).with_cookies_from(&bob).await;
    app.get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("boxes.0.work", "clean")
        .etc();

    app.travel(1.minutes());
    let mut record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    laravel::model::update!(record {
        launched_at: laravel::now()
    })
    .await?;

    app.get("/?view=mine")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("boxes.0.work", Value::Null)
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_opens_their_archive_whose_repository_is_no_name_any_more(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, carol, _) = people(&app).await?;
    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;
    let archive = Archive::query().first().await?.expect("an archive");
    laravel::model::update!(Archive::query().filter(Archive::id.eq(archive.id)) { repo: "no name" }).await?;
    let pages = [
        format!("/archives/{}", archive.id),
        format!("/archives/{}/sessions/{SESSION}", archive.id),
        format!("/archives/{}/download", archive.id),
    ];

    app.get("/?view=deleted")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .has_count("archives", 1)
        .etc();
    for page in &pages {
        app.get(page).with_cookies_from(&bob).await.assert_ok();
    }

    let http = client::fake().prevent_stray_requests();
    for page in &pages {
        app.get(page).with_cookies_from(&carol).await.assert_not_found();
    }
    http.assert_nothing_sent();

    Ok(())
}

/// The archive of a Box may hold what the Box's token fetched from sibling repositories, and
/// it outlives the Box's record. So the delete itself must copy who the Box was for.
#[laravel::test(app = simulated_app)]
async fn deleting_a_box_that_is_its_launchers_alone_leaves_an_archive_that_is_too(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let project = Project::with("stopped");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, carol, _) = people(&app).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("bob's Box");
    let asked = app::actions::launch::Siblings::of(&["studio"]).unwrap();
    app::actions::box_github::note_asked(&record, &asked).await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    let archive = Archive::query().first().await?.expect("an archive");
    assert!(archive.deleted_at.is_some(), "{}", stored_log().await?);
    assert!(archive.launcher_alone);
    assert!(!archive.audience().admits_others());
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&bob)
        .await
        .assert_ok();
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&carol)
        .await
        .assert_not_found();

    Ok(())
}

/// The other half: the archive of a Box that never asked stays for the repository's readers.
#[laravel::test(app = simulated_app)]
async fn deleting_a_shared_box_leaves_an_archive_for_the_repositorys_readers(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    let project = Project::with("stopped");
    let _processes = sc(&project, OnBox::honest(), &[]);
    let (bob, carol, _) = people(&app).await?;

    app.delete(format!("/boxes/{BOX}")).with_cookies_from(&bob).await;

    let archive = Archive::query().first().await?.expect("an archive");
    assert!(!archive.launcher_alone);
    app.get(format!("/archives/{}", archive.id))
        .with_cookies_from(&carol)
        .await
        .assert_ok();

    Ok(())
}

/// The keep time is for the archives of deleted Boxes: a running Box's capture (#436) is never
/// expired, however old it is.
#[laravel::test(app = week_app)]
async fn the_keep_time_never_expires_a_running_boxs_capture(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let project = Project::with("running");
    let _processes = sc(&project, OnBox::honest(), &[]);
    people(&app).await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(BOX))
        .await?
        .expect("the Box");
    let capture = create!(Archive {
        file: format!("{BOX}-{}-capture-20261216-100000.000.tar.zst", record.id),
        machine: BOX,
        box_id: record.id,
        user_id: record.user_id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        bytes: 1_u64,
        tar_sha256: "0".repeat(64),
        tar_bytes: 1_u64,
        fingerprint: Some("a".repeat(64)),
    })
    .await?;
    disk.put(&capture.path(), b"a snapshot".to_vec()).await?;

    app.travel((30 * 24).hours());
    assert_eq!(archives::expire().await?, 0);

    disk.assert_exists(&capture.path()).await;
    app.assert_database_count("archives", 1).await;

    Ok(())
}
