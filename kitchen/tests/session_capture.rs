//! Capturing a running Box's sessions (#436): a snapshot every so often and before a stop, kept
//! as the Box's archive row that is not shown yet, fetched only when the Box's files changed;
//! and the capture of a Box lost outside the Kitchen becoming its archive.

mod support;

use std::sync::{Arc, Mutex};

use app::actions::agent_sessions::index;
use app::actions::archives::{self, Scratch};
use app::actions::session_capture;
use app::models::{AgentSession, Archive, BoxRecord, JobState};
use laravel::model::update;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::storage::{self, FakeDisk};
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;
use support::sessions::*;

const BOX: &str = "lena-kitchen-7";

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
}

/// What the fake Box holds and how its Launch Project answers.
#[derive(Clone)]
struct FakeBox {
    listed: Arc<Mutex<Option<Vec<String>>>>,
    fingerprint: Arc<Mutex<String>>,
    tar: Arc<Mutex<Vec<u8>>>,
    fetch_fails: Arc<Mutex<bool>>,
}

impl FakeBox {
    fn new(tar: Vec<u8>) -> Self {
        Self {
            listed: Arc::new(Mutex::new(Some(vec![BOX.to_owned()]))),
            fingerprint: Arc::new(Mutex::new("a".repeat(64))),
            tar: Arc::new(Mutex::new(tar)),
            fetch_fails: Arc::new(Mutex::new(false)),
        }
    }

    /// The Box's files changed: a new fingerprint and a new tar.
    fn changes_to(&self, tar: Vec<u8>, fingerprint: char) {
        *self.tar.lock().unwrap() = tar;
        *self.fingerprint.lock().unwrap() = fingerprint.to_string().repeat(64);
    }

    fn sc(&self) -> ProcessFake {
        let (listed, fingerprint, packed, sent, fails) = (
            self.listed.clone(),
            self.fingerprint.clone(),
            self.tar.clone(),
            self.tar.clone(),
            self.fetch_fails.clone(),
        );
        process::fake()
            .with("sc ls --json *", move |_: &Invocation| match &*listed.lock().unwrap() {
                None => process::result().exit_code(1).error_output("Incus did not answer\n"),
                Some(names) => {
                    let entries: Vec<Value> = names
                        .iter()
                        .map(|name| json!({ "name": name, "kind": "machine", "state": "running" }))
                        .collect();
                    process::result().output(
                        json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] })
                            .to_string(),
                    )
                }
            })
            .with("sc connect -q *bash -s -- fingerprint*", move |_: &Invocation| {
                process::result().output(format!("{}\n", fingerprint.lock().unwrap()))
            })
            .with("sc connect -q *bash -s -- capture*", move |_: &Invocation| {
                let tar = packed.lock().unwrap();
                process::result().output(format!("{} {}\n", sha256_of(&tar), tar.len()))
            })
            .with("sc connect -q *cat ~/.kitchen-capture.tar*", move |_: &Invocation| {
                if *fails.lock().unwrap() {
                    return process::result().exit_code(1).error_output("connection lost\n");
                }
                process::result().output(sent.lock().unwrap().clone())
            })
            .with("sc connect -q *rm -f ~/.kitchen-capture.tar*", "")
            .with("sc connect -q *bash -s*", "Work: clean\n")
            .with("sc stop *", "")
            .prevent_stray_processes()
    }
}

fn ran(processes: &ProcessFake, part: &str) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains(part))
        .count()
}

async fn the_capture() -> laravel::Result<Archive> {
    Ok(Archive::query().first().await?.expect("a capture"))
}

async fn stored_tar(disk: &FakeDisk, archive: &Archive) -> laravel::Result<Vec<u8>> {
    Ok(zstd::decode_all(
        &disk.get_with_limit(&archive.path(), 64 << 20).await?[..],
    )?)
}

fn first_tar() -> Vec<u8> {
    tar_of(&[(CLAUDE_PATH, CLAUDE.as_bytes().to_vec())])
}

fn second_tar() -> Vec<u8> {
    tar_of(&[
        (CLAUDE_PATH, CLAUDE.as_bytes().to_vec()),
        (CODEX_PATH, CODEX.as_bytes().to_vec()),
    ])
}

#[laravel::test(app = simulated_app)]
async fn a_running_box_is_captured_and_fetched_again_only_when_its_files_change(
    app: Application,
) -> laravel::Result<()> {
    let lena_browser = sign_in(&app, &lena()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let disk = storage::fake("local")?;
    let fake = FakeBox::new(first_tar());
    let processes = fake.sc();

    session_capture::capture_due().await?;

    let capture = the_capture().await?;
    assert_eq!(capture.deleted_at, None);
    assert_eq!(capture.box_id, Some(record.id));
    assert_eq!(capture.fingerprint, Some("a".repeat(64)));
    assert!(capture.captured_at.is_some());
    assert_eq!(stored_tar(&disk, &capture).await?, first_tar());
    app.get(format!("/archives/{}", capture.id))
        .with_cookies_from(&lena_browser)
        .await
        .assert_not_found();

    session_capture::capture_due().await?;
    assert_eq!(
        ran(&processes, "cat ~/.kitchen-capture.tar"),
        1,
        "an unchanged Box is not fetched"
    );

    fake.changes_to(second_tar(), 'b');
    session_capture::capture_due().await?;
    assert_eq!(ran(&processes, "cat ~/.kitchen-capture.tar"), 2);
    app.assert_database_count("archives", 1).await;
    let again = the_capture().await?;
    assert_eq!(again.id, capture.id, "one capture per Box, overwritten in place");
    assert_ne!(again.file, capture.file);
    disk.assert_missing(&capture.path()).await;
    assert_eq!(stored_tar(&disk, &again).await?, second_tar());

    index::run(10).await?;
    assert_eq!(
        AgentSession::query()
            .filter(AgentSession::archive_id.eq(again.id))
            .count()
            .await?,
        2
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_capture_that_fails_writes_nothing(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;
    let disk = storage::fake("local")?;
    let fake = FakeBox::new(first_tar());
    let processes = fake.sc();

    *fake.fetch_fails.lock().unwrap() = true;
    session_capture::capture_due().await?;
    app.assert_database_count("archives", 0).await;
    disk.assert_missing(&format!("archives/partial/{BOX}-capture.tar.zst"))
        .await;

    *fake.fetch_fails.lock().unwrap() = false;
    *fake.listed.lock().unwrap() = None;
    session_capture::capture_due().await?;
    app.assert_database_count("archives", 0).await;
    assert_eq!(ran(&processes, "fingerprint"), 1, "a failed sc ls reaches no Box");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_with_an_unfinished_job_is_not_captured(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let (_, mut job) = launched_box("lena", "kitchen", 7).await?;
    update!(job {
        state: JobState::Running
    })
    .await?;
    let _disk = storage::fake("local")?;
    let processes = FakeBox::new(first_tar()).sc();

    session_capture::capture_due().await?;

    assert_eq!(ran(&processes, "sc connect"), 0);
    app.assert_database_count("archives", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stop_captures_first(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;
    let _disk = storage::fake("local")?;
    let processes = FakeBox::new(first_tar()).sc();

    app::actions::stop::stop(&BOX.parse()?).await?;

    app.assert_database_count("archives", 1).await;
    let order: Vec<String> = processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .collect();
    let captured = order
        .iter()
        .position(|command| command.contains("cat ~/.kitchen-capture.tar"));
    let stopped = order.iter().position(|command| command.starts_with("sc stop"));
    assert!(captured < stopped && captured.is_some(), "{order:?}");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stop_goes_on_when_the_capture_fails(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;
    let _disk = storage::fake("local")?;
    let fake = FakeBox::new(first_tar());
    *fake.fetch_fails.lock().unwrap() = true;
    let processes = fake.sc();

    app::actions::stop::stop(&BOX.parse()?).await?;

    assert_eq!(ran(&processes, "sc stop"), 1);
    app.assert_database_count("archives", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_lost_outside_the_kitchen_leaves_its_capture_as_its_archive(app: Application) -> laravel::Result<()> {
    let lena_browser = sign_in(&app, &lena()).await;
    let (record, mut job) = launched_box("lena", "kitchen", 7).await?;
    let _disk = storage::fake("local")?;
    let fake = FakeBox::new(first_tar());
    let _processes = fake.sc();
    session_capture::capture_due().await?;
    let capture = the_capture().await?;

    *fake.listed.lock().unwrap() = None;
    session_capture::capture_due().await?;
    assert_eq!(
        the_capture().await?.deleted_at,
        None,
        "a failed sc ls marks nothing lost"
    );

    *fake.listed.lock().unwrap() = Some(Vec::new());
    update!(job {
        state: JobState::Running
    })
    .await?;
    session_capture::capture_due().await?;
    assert_eq!(
        the_capture().await?.deleted_at,
        None,
        "a Box with a job going on is not lost"
    );

    update!(job { state: JobState::Done }).await?;
    session_capture::capture_due().await?;
    assert_eq!(
        the_capture().await?.deleted_at,
        None,
        "one listing without the Machine promotes nothing"
    );

    app.travel(15.minutes());
    *fake.listed.lock().unwrap() = Some(vec![BOX.to_owned()]);
    session_capture::capture_due().await?;
    *fake.listed.lock().unwrap() = Some(Vec::new());
    session_capture::capture_due().await?;
    app.travel(5.minutes());
    session_capture::capture_due().await?;
    assert_eq!(
        the_capture().await?.deleted_at,
        None,
        "a listing with the Machine starts the count again, and two listings minutes apart are not enough"
    );

    app.travel(15.minutes());
    session_capture::capture_due().await?;
    let lost = the_capture().await?;
    assert_eq!(lost.id, capture.id);
    assert!(lost.deleted_at.is_some());
    assert!(lost.lost);
    assert!(BoxRecord::find(record.id).await?.is_some(), "the record stays");
    app.get(format!("/archives/{}", lost.id))
        .with_cookies_from(&lena_browser)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Archives/Show")
        .etc();

    Ok(())
}

/// A capture never loses what it had: a file the Box removed since (Claude Code's
/// `cleanupPeriodDays`) stays in the stored capture, and T3's database, which is one file, is kept
/// as it was when threads went from it. The index keeps their sessions, ratings and transcripts.
#[laravel::test(app = simulated_app)]
async fn a_capture_keeps_the_sessions_the_box_no_longer_has(app: Application) -> laravel::Result<()> {
    let lena_browser = sign_in(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;
    let disk = storage::fake("local")?;
    let fake = FakeBox::new(every_agent().await);
    let _processes = fake.sc();
    session_capture::capture_due().await?;
    index::run(10).await?;
    let all = AgentSession::query()
        .order_by(AgentSession::session_key.asc())
        .get()
        .await?;
    assert_eq!(all.len(), 5);
    let mut rated = all.iter().find(|session| session.session_key == "s-1").unwrap().clone();
    update!(rated { rating: Some(5_i64) }).await?;
    let sub_thread = all
        .iter()
        .find(|session| session.session_key == "thr-sub")
        .unwrap()
        .clone();

    fake.changes_to(
        tar_of(&[
            (CODEX_PATH, CODEX.as_bytes().to_vec()),
            (
                T3_PATH,
                t3_database_then(
                    "DELETE FROM orchestration_v2_projection_turn_items WHERE thread_id = 'thr-sub';
                     DELETE FROM orchestration_v2_projection_threads WHERE thread_id = 'thr-sub';",
                )
                .await,
            ),
        ]),
        'b',
    );
    session_capture::capture_due().await?;
    index::run(10).await?;

    let capture = the_capture().await?;
    let stored = stored_tar(&disk, &capture).await?;
    assert_eq!(capture.tar_sha256, sha256_of(&stored), "the row names the stored tar");
    let mut members = Vec::new();
    for entry in tar::Archive::new(&stored[..]).entries()? {
        members.push(entry?.path()?.to_string_lossy().into_owned());
    }
    assert!(
        members.contains(&CLAUDE_PATH.to_owned()) && members.contains(&SUBAGENT_PATH.to_owned()),
        "{members:?}"
    );
    assert!(
        members
            .iter()
            .any(|member| member.starts_with(".kitchen-kept/") && member.ends_with(T3_PATH)),
        "{members:?}"
    );
    assert_eq!(AgentSession::query().count().await?, 5);
    assert_eq!(AgentSession::find(rated.id).await?.unwrap().rating, Some(5));
    let page = app
        .get(format!("/stats/sessions/{}", sub_thread.id))
        .with_cookies_from(&lena_browser)
        .await;
    let chunk = page.assert_inertia().prop("chunk").expect("chunk").clone();
    assert!(!chunk["entries"].as_array().unwrap().is_empty(), "{chunk}");

    // Nothing more went: the next snapshot needs no kept copy again.
    fake.changes_to(tar_of(&[(CODEX_PATH, CODEX.as_bytes().to_vec())]), 'c');
    session_capture::capture_due().await?;
    let again = stored_tar(&disk, &the_capture().await?).await?;
    let kept = tar::Archive::new(&again[..])
        .entries()?
        .filter(|entry| {
            entry.as_ref().is_ok_and(|entry| {
                entry
                    .path()
                    .is_ok_and(|path| path.to_string_lossy().starts_with(".kitchen-kept/"))
            })
        })
        .count();
    assert_eq!(kept, 1, "a kept copy is carried over, not copied again");

    Ok(())
}

/// The index's failed tries are of one tar: a new snapshot is due at once, with every try left.
#[laravel::test(app = simulated_app)]
async fn a_new_snapshot_starts_the_index_tries_again(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;
    let _disk = storage::fake("local")?;
    let fake = FakeBox::new(first_tar());
    let _processes = fake.sc();
    session_capture::capture_due().await?;
    let mut capture = the_capture().await?;
    update!(capture {
        index_attempts: 4_i64,
        index_error: Some("the database is locked".to_owned()),
        index_retry_at: Some(laravel::time::Timestamp::from(laravel::now()) + 2.hours()),
    })
    .await?;
    assert!(index::due(10).await?.is_empty());

    fake.changes_to(second_tar(), 'b');
    session_capture::capture_due().await?;

    let again = the_capture().await?;
    assert_eq!(
        (again.index_attempts, again.index_error.as_deref(), again.index_retry_at),
        (0, None, None)
    );
    assert_eq!(
        index::due(10)
            .await?
            .iter()
            .map(|archive| archive.id)
            .collect::<Vec<_>>(),
        [again.id]
    );

    Ok(())
}

/// A merge only compares T3's thread ids, and finds the same threads the index reads: one with
/// turn items and no thread row too.
#[laravel::test(app = simulated_app)]
async fn a_merge_compares_the_threads_the_index_reads(_app: Application) -> laravel::Result<()> {
    let path = std::env::temp_dir().join(format!("kitchen-test-ids-{}.sqlite", std::process::id()));
    std::fs::write(
        &path,
        t3_database_then("DELETE FROM orchestration_v2_projection_threads WHERE thread_id = 'thr-sub';").await,
    )?;

    let ids = app::actions::agent_sessions::t3::thread_ids(&path).await;
    let read: std::collections::BTreeSet<String> = app::actions::agent_sessions::t3::read(&path)
        .await?
        .into_iter()
        .map(|(thread, _)| thread.id)
        .collect();
    let _ = std::fs::remove_file(&path);

    let ids = ids?;
    assert!(ids.contains("thr-sub"), "{ids:?}");
    assert_eq!(ids, read);

    Ok(())
}

/// A merge's working files are as big as a Box's sessions: they go on the storage disk, never in
/// the temp directory, which can be memory.
#[laravel::test(app = simulated_app)]
async fn a_merge_works_on_the_storage_disk(_app: Application) -> laravel::Result<()> {
    let scratch = Scratch::new("probe")?;
    let directory = scratch.dir().to_path_buf();
    std::fs::write(scratch.path("file"), b"x")?;

    let disk = laravel::config().app.base_path.join("storage/app/private");
    assert!(directory.starts_with(&disk), "{directory:?}");
    assert!(!directory.starts_with(std::env::temp_dir()), "{directory:?}");
    drop(scratch);
    assert!(!directory.exists(), "the guard removes its directory");

    Ok(())
}

/// What a crash left in the scratch directory goes when a capture or an index run starts: every
/// entry older than an hour. A newer one may be a job's that runs.
#[laravel::test(app = simulated_app)]
async fn what_a_crash_left_in_the_scratch_directory_goes(_app: Application) -> laravel::Result<()> {
    let root = archives::scratch_root();
    let left = root.join(format!("left-{}", std::process::id()));
    let left_file = root.join(format!("left-{}.sqlite", std::process::id()));
    std::fs::create_dir_all(left.join("inner"))?;
    std::fs::write(left.join("inner/old.sqlite"), b"x")?;
    std::fs::write(&left_file, b"x")?;
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
    std::fs::File::open(&left)?.set_modified(two_hours_ago)?;
    std::fs::File::options()
        .write(true)
        .open(&left_file)?
        .set_modified(two_hours_ago)?;
    let running = Scratch::new("running")?;

    index::run(10).await?;

    assert!(!left.exists() && !left_file.exists());
    assert!(running.dir().exists(), "a job's directory from the last hour stays");

    Ok(())
}

/// A stored capture that cannot be read is set aside as it is, never removed or written over, and
/// shown on the Box's statistics page; the next snapshot starts a new capture, so capturing goes
/// on and an unchanged Box is not fetched again and again.
#[laravel::test(app = simulated_app)]
async fn a_capture_that_cannot_be_read_is_set_aside_and_capturing_goes_on(app: Application) -> laravel::Result<()> {
    let lena_browser = sign_in(&app, &lena()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let disk = storage::fake("local")?;
    let fake = FakeBox::new(first_tar());
    let processes = fake.sc();
    session_capture::capture_due().await?;
    let broken = the_capture().await?;
    disk.put(&broken.path(), b"not a zst".to_vec()).await?;

    fake.changes_to(second_tar(), 'b');
    session_capture::capture_due().await?;

    let aside = Archive::find(broken.id).await?.expect("the capture set aside");
    assert!(aside.unreadable.is_some());
    assert_eq!((aside.file.as_str(), aside.deleted_at), (broken.file.as_str(), None));
    assert_eq!(
        disk.get(&broken.path()).await?,
        "not a zst",
        "its file is left as it is"
    );
    let fresh = app::actions::archives::capture_of(&record)
        .await?
        .expect("a new capture");
    assert_ne!(fresh.id, broken.id);
    assert_eq!(stored_tar(&disk, &fresh).await?, second_tar());

    session_capture::capture_due().await?;
    assert_eq!(
        ran(&processes, "cat ~/.kitchen-capture.tar"),
        2,
        "an unchanged Box is not fetched again"
    );

    let page = app
        .get(format!("/boxes/{BOX}/stats"))
        .with_cookies_from(&lena_browser)
        .await;
    let set_aside = page.assert_inertia().prop("set_aside").expect("set_aside").clone();
    assert_eq!(set_aside[0]["file"], json!(broken.file), "{set_aside}");

    *fake.listed.lock().unwrap() = Some(Vec::new());
    session_capture::capture_due().await?;
    app.travel(15.minutes());
    session_capture::capture_due().await?;
    assert!(Archive::find(fresh.id).await?.unwrap().lost);
    let still = Archive::find(broken.id).await?.expect("never removed");
    assert!(
        still.deleted_at.is_some(),
        "it ends with its Box's lifetime, as a deleted Box's archive"
    );
    assert_eq!(still.file, broken.file);
    disk.assert_exists(&broken.path()).await;

    Ok(())
}

/// A Box whose capture was set aside and that never got a new one: when its Machine goes outside
/// the Kitchen, or a Launch makes it a new Machine, the set-aside capture is a deleted Box's
/// archive.
#[laravel::test(app = simulated_app)]
async fn a_set_aside_capture_ends_with_its_boxs_lifetime(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;
    let disk = storage::fake("local")?;
    let fake = FakeBox::new(first_tar());
    let _processes = fake.sc();
    session_capture::capture_due().await?;
    let broken = the_capture().await?;
    app::actions::archives::set_aside(&broken, "could not be read").await?;

    *fake.listed.lock().unwrap() = Some(Vec::new());
    session_capture::capture_due().await?;
    app.travel(15.minutes());
    session_capture::capture_due().await?;
    assert!(Archive::find(broken.id).await?.unwrap().deleted_at.is_some());
    disk.assert_exists(&broken.path()).await;

    let (other, _) = launched_box("lena", "kitchen", 8).await?;
    let mut aside = Archive::find(broken.id).await?.unwrap();
    update!(aside {
        box_id: Some(other.id),
        deleted_at: None::<laravel::time::Timestamp>
    })
    .await?;
    app::actions::archives::end_lifetime(&other).await?;
    assert!(Archive::find(broken.id).await?.unwrap().deleted_at.is_some());
    app.assert_database_count("archives", 1).await;

    Ok(())
}

/// A new snapshot that cannot be read says nothing of the stored capture: the merge fails with an
/// ordinary error, retried by the next run, and the good capture is not set aside.
#[laravel::test(app = simulated_app)]
async fn a_new_snapshot_that_cannot_be_read_is_no_unreadable_capture(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let disk = storage::fake("local")?;
    let mut previous = deleted_archive("lena", "kitchen", 7).await?;
    keep(&disk, &mut previous, &first_tar()).await?;
    disk.put("archives/partial.tar.zst", b"not a zst".to_vec()).await?;

    let error = app::actions::capture_merge::grow(&previous, "archives/partial.tar.zst")
        .await
        .expect_err("the merge fails");

    assert!(!error.is::<app::actions::capture_merge::Unreadable>(), "{error}");

    Ok(())
}

/// A new snapshot gets a session store of its own and the last one's goes (#519): a page of the
/// capture reads what the Box wrote since.
#[laravel::test(app = simulated_app)]
async fn a_new_snapshot_replaces_the_captures_session_store(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    launched_box("lena", "kitchen", 7).await?;
    let disk = storage::fake("local")?;
    let fake = FakeBox::new(first_tar());
    let _processes = fake.sc();
    let store_of = |archive: &Archive| format!("session-store/{}/manifest.json", archive.tar_sha256);

    session_capture::capture_due().await?;
    index::run(10).await?;
    let first = the_capture().await?;
    disk.assert_exists(&store_of(&first)).await;

    let grown = format!(
        "{CLAUDE}{}\n",
        r#"{"type":"user","timestamp":"2026-12-16T10:05:00.000Z","message":{"role":"user","content":"One more thing"}}"#
    );
    fake.changes_to(tar_of(&[(CLAUDE_PATH, grown.as_bytes().to_vec())]), 'b');
    session_capture::capture_due().await?;
    index::run(10).await?;
    let second = the_capture().await?;

    assert_ne!(second.tar_sha256, first.tar_sha256);
    disk.assert_exists(&store_of(&second)).await;
    disk.assert_missing(&store_of(&first)).await;
    let read = archives::member_range(&second, CLAUDE_PATH, 0, 1 << 20).await?;
    assert_eq!(read, Some((grown.len() as u64, grown.into_bytes())));

    Ok(())
}
