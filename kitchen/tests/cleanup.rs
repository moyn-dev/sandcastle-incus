use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use app::actions::cleanup::{self, Action, Facts, Outlook, Rules, Target, Used, decide};
use app::models::{
    Archive, BoxRecord, BoxWatch, CleanupMode, CleanupNote, CleanupRun, Job, JobKind, JobState, NoteKind, RunState,
    Setting, TargetState, User, Work,
};
use laravel::http::client;
use laravel::model::{create, update};
use laravel::process::{self, Invocation, ProcessFake};
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The Kitchen's own GitHub App as the App's tests store it.
#[allow(dead_code, unused_imports)]
#[path = "github_app/support.rs"]
mod github_app;

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const DAY: i64 = 24;

fn app_with(envs: &[(&'static str, &'static str)]) -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
            ("KITCHEN_ADMINS", "alice"),
        ])
        .with_envs(envs.iter().copied())
        .create()
}

/// A fresh deploy: Cleanup is off until the operator or a Kitchen admin says otherwise.
fn fresh_app() -> Application {
    app_with(&[])
}

fn reporting_app() -> Application {
    app_with(&[("KITCHEN_CLEANUP", "report")])
}

fn acting_app() -> Application {
    app_with(&[("KITCHEN_CLEANUP", "act")])
}

async fn sign_in(app: &Application, login: &str, form: &[(&str, &str)]) -> TestResponse {
    let mut fields = vec![("token", SIMULATE_TOKEN), ("login", login)];
    fields.extend(form.iter().copied());
    app.post("/auth/simulate").form(fields).await
}

/// Alice is the Kitchen admin and reads the repository.
async fn alice(app: &Application) -> TestResponse {
    sign_in(
        app,
        "alice",
        &[("read", "moyn-dev/kitchen"), ("issues", "moyn-dev/kitchen#7")],
    )
    .await
}

fn ago(hours: i64) -> Timestamp {
    Timestamp::from(laravel::now()) - hours.hours()
}

/// Bob's Box for moyn-dev/kitchen#7, launched `hours` ago.
async fn bobs_box(app: &Application, launched_hours_ago: i64) -> laravel::Result<BoxRecord> {
    sign_in(app, "bob", &[("read", "moyn-dev/kitchen")]).await;
    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob signed in");

    create!(BoxRecord {
        machine: BOX,
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        title: "Clean up",
        launched_at: ago(launched_hours_ago),
    })
    .await
}

/// The Box was stopped through the Kitchen `hours` ago, and this is what the stop found.
async fn stopped_with(record: &BoxRecord, work: Work, hours_ago: i64) -> laravel::Result<()> {
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        work: work,
        work_checked_at: ago(hours_ago),
    })
    .await?;

    Ok(())
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn box_tar() -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    let data = b"{\"type\":\"user\",\"message\":{\"content\":\"hello\"}}\n";
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(
        &mut header,
        ".claude/projects/-home-bob-kitchen/s.jsonl",
        data.as_slice(),
    )
    .unwrap();
    tar.into_inner().unwrap()
}

/// What a fake Box answers.
#[derive(Clone)]
struct FakeBox {
    state: &'static str,
    /// What its git says when asked for work that was not pushed.
    work: &'static str,
    /// What it prints when asked for its activity. `None`: it does not answer.
    activity: Option<String>,
    /// Whether it can pack its sessions for an archive.
    packs: bool,
    /// Whether `sc start` starts it.
    starts: bool,
    /// Whether it answers `sc connect` once it runs.
    answers: bool,
    /// Another Box that is stopped, outside the Kitchen, while this one is asked for its activity.
    stops_meanwhile: Option<&'static str>,
}

/// The Launch Project as a fake `sc` shows and changes it.
#[derive(Clone, Default)]
struct Project(Arc<Mutex<BTreeMap<String, FakeBox>>>);

impl Project {
    fn with(state: &'static str, work: &'static str, activity: Option<String>) -> Self {
        let project = Self::default();
        project.add(BOX, state, work, activity);
        project
    }

    fn add(&self, name: &str, state: &'static str, work: &'static str, activity: Option<String>) {
        self.0.lock().unwrap().insert(
            name.to_owned(),
            FakeBox {
                state,
                work,
                activity,
                packs: true,
                starts: true,
                answers: true,
                stops_meanwhile: None,
            },
        );
    }

    fn change(&self, name: &str, change: impl FnOnce(&mut FakeBox)) {
        change(self.0.lock().unwrap().get_mut(name).expect("the Box is on Sandcastle"));
    }

    fn state(&self, name: &str) -> Option<&'static str> {
        self.0.lock().unwrap().get(name).map(|machine| machine.state)
    }

    fn listing(&self) -> String {
        let entries: Vec<Value> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|(name, machine)| json!({ "name": name, "kind": "machine", "state": machine.state, "privateIP": "10.0.0.5" }))
            .collect();
        json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
    }
}

/// The Box a command names: the word after the Launch Project's path.
fn named(invocation: &Invocation) -> String {
    let command = invocation.command();
    let after = command.split(&format!("{PROJECT}/")).nth(1).unwrap_or_default();
    after.split_whitespace().next().unwrap_or_default().to_owned()
}

/// A fake `sc` over the project. Every command that is not faked fails the test.
fn sc(project: &Project) -> ProcessFake {
    let tar = box_tar();
    let packed = format!("{} {}\n", sha256(&tar), tar.len());
    let (listed, started, stopped, deleted, asked, reached) = (
        project.clone(),
        project.clone(),
        project.clone(),
        project.clone(),
        project.clone(),
        project.clone(),
    );

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            process::result().output(listed.listing())
        })
        .with("sc start *", move |invocation: &Invocation| {
            let mut starts = true;
            started.change(&named(invocation), |machine| {
                starts = machine.starts;
                if starts {
                    machine.state = "running";
                }
            });
            process::result().exit_code(if starts { 0 } else { 1 })
        })
        .with("sc stop *", move |invocation: &Invocation| {
            stopped.change(&named(invocation), |machine| machine.state = "stopped");
            process::result()
        })
        .with("sc delete *", move |invocation: &Invocation| {
            deleted.0.lock().unwrap().remove(&named(invocation));
            process::result().output("Deleted.\n")
        })
        .with("sc connect -q * -- true", move |invocation: &Invocation| {
            let answers = reached
                .0
                .lock()
                .unwrap()
                .get(&named(invocation))
                .is_some_and(|machine| machine.answers);
            process::result().exit_code(if answers { 0 } else { 1 })
        })
        .with("sc connect -q *bash -s*", move |invocation: &Invocation| {
            let script = String::from_utf8_lossy(invocation.input().unwrap_or_default()).into_owned();
            let machine = asked.0.lock().unwrap().get(&named(invocation)).cloned();
            let Some(machine) = machine else {
                return process::result().exit_code(1);
            };
            if script.contains("kitchen-archive.tar") {
                if machine.packs {
                    process::result().output(format!("Creating archive\n{packed}"))
                } else {
                    process::result().exit_code(1)
                }
            } else if script.contains("orchestration") {
                if let Some(other) = machine.stops_meanwhile {
                    asked.change(other, |machine| machine.state = "stopped");
                }
                match machine.activity {
                    Some(said) => process::result().output(said),
                    None => process::result().exit_code(255),
                }
            } else {
                process::result().output(machine.work)
            }
        })
        .with("sc connect -q *cat ~/.kitchen-archive.tar*", move |_: &Invocation| {
            process::result().output(tar.clone())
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

/// T3 lists one thread, last touched `hours` ago, with an agent in `status`.
fn t3_thread(status: &str, hours_ago: i64) -> Option<String> {
    let at = ago(hours_ago).to_string();
    Some(format!(
        "Sessions: \nT3: threads\n{}\n",
        json!({ "threads": [{ "status": status, "createdAt": at, "latestUserMessageAt": at }] })
    ))
}

fn t3_down() -> Option<String> {
    Some("Sessions: \nT3: down\n".to_owned())
}

async fn notes() -> laravel::Result<Vec<(String, NoteKind)>> {
    Ok(CleanupNote::query()
        .order_by(CleanupNote::id.asc())
        .get()
        .await?
        .into_iter()
        .map(|note| (note.machine, note.what))
        .collect())
}

async fn last_run() -> laravel::Result<CleanupRun> {
    Ok(CleanupRun::query()
        .order_by(CleanupRun::id.desc())
        .first()
        .await?
        .expect("a run"))
}

/// Alice starts a run from the page, signed in afresh so that the run has her token.
async fn run_now(app: &Application) -> laravel::Result<CleanupRun> {
    let alice = alice(app).await;
    app.post("/cleanup/runs").with_cookies_from(&alice).await;

    last_run().await
}

fn rules() -> Rules {
    Rules {
        idle: 3 * 86_400,
        stopped: 30 * 86_400,
        closed: 7 * 86_400,
        every: 86_400,
    }
}

/// A Box by name, what is known of it, and what a run does to it after so many days.
type Case = (&'static str, Facts, Vec<(i64, Option<Action>)>);

#[laravel::test(app = fresh_app)]
async fn the_rules_decide_each_box_from_its_facts_as_time_passes(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let start = Timestamp::from(laravel::now());
    let running = |used: Used| Facts {
        running: true,
        used,
        work: None,
        target: Target::Unknown,
        is_pull_request: false,
        gave_up: None,
    };
    let stopped = |work: Option<Work>, target: Target, is_pull_request: bool| Facts {
        running: false,
        used: Used::NotRead,
        work: work.map(|work| (work, start)),
        target,
        is_pull_request,
        gave_up: None,
    };
    let unknown = || Used::Unknown("the Box did not answer".to_owned());
    use Action::{Delete, Stop};
    use Target::{Known, Nothing, Unknown};
    use TargetState::{Closed, Merged, Open};
    use Work::{Clean, NotPushed};

    let table: Vec<Case> = vec![
        (
            "running, never read",
            running(Used::NotRead),
            vec![(0, None), (400, None)],
        ),
        (
            "running, activity unknown",
            running(unknown()),
            vec![(0, None), (3, None), (400, None)],
        ),
        (
            "running, an agent works",
            running(Used::Working),
            vec![(0, None), (400, None)],
        ),
        (
            "running, last used at the start",
            running(Used::Last(start)),
            vec![(0, None), (2, None), (3, Some(Stop)), (400, Some(Stop))],
        ),
        (
            "stopped, nobody looked at its work",
            stopped(None, Known(Closed), false),
            vec![(0, None), (30, None), (400, None)],
        ),
        (
            "stopped, work not pushed",
            stopped(Some(NotPushed), Known(Closed), false),
            vec![(0, None), (7, None), (30, None), (4000, None)],
        ),
        (
            "stopped, clean, issue open",
            stopped(Some(Clean), Known(Open), false),
            vec![(0, None), (7, None), (29, None), (30, Some(Delete))],
        ),
        (
            "stopped, clean, issue state not known",
            stopped(Some(Clean), Unknown, false),
            vec![(7, None), (29, None), (30, Some(Delete))],
        ),
        (
            "stopped, clean, for a repository",
            stopped(Some(Clean), Nothing, false),
            vec![(7, None), (29, None), (30, Some(Delete))],
        ),
        (
            "stopped, clean, issue closed",
            stopped(Some(Clean), Known(Closed), false),
            vec![(0, None), (6, None), (7, Some(Delete))],
        ),
        (
            "stopped, clean, pull request merged",
            stopped(Some(Clean), Known(Merged), true),
            vec![(6, None), (7, Some(Delete))],
        ),
    ];

    for (name, facts, expected) in &table {
        let outlook = decide(facts, &rules());
        for (days, action) in expected {
            app.travel_to(start + (days * DAY).hours());
            assert_eq!(
                outlook.due(Timestamp::from(laravel::now())),
                *action,
                "{name}, after {days} days: {outlook:?}"
            );
        }
    }

    // An operator may make the wait for a closed issue the longer one. Not knowing the state
    // then takes that one: it never shortens a wait.
    let closed_waits_longer = Rules {
        stopped: 30 * 86_400,
        closed: 60 * 86_400,
        ..rules()
    };
    for (target, days) in [(Unknown, 60), (Known(Closed), 60), (Known(Open), 30), (Nothing, 30)] {
        let outlook = decide(&stopped(Some(Clean), target, false), &closed_waits_longer);
        app.travel_to(start + ((days - 1) * DAY).hours());
        assert_eq!(outlook.due(Timestamp::from(laravel::now())), None, "{target:?}");
        app.travel_to(start + (days * DAY).hours());
        assert_eq!(outlook.due(Timestamp::from(laravel::now())), Some(Delete), "{target:?}");
    }

    let merged = decide(&stopped(Some(Clean), Known(Merged), true), &rules());
    assert!(
        merged.why().ends_with("its work pushed, its pull request merged"),
        "{merged:?}"
    );
    let unread = decide(&running(unknown()), &rules());
    assert_eq!(
        unread,
        Outlook::Keep {
            why: "its activity could not be read: the Box did not answer".to_owned()
        }
    );

    Ok(())
}

#[laravel::test(app = reporting_app)]
async fn report_mode_changes_nothing_and_names_what_act_mode_then_does(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let record = bobs_box(&app, 4 * DAY).await?;
    let project = Project::with("running", "Work: clean\n", t3_thread("idle", 4 * DAY));
    project.add("someone-elses-machine", "running", "Work: clean\n", None);
    let processes = sc(&project);

    let run = run_now(&app).await?;

    assert_eq!((run.mode, run.state), (CleanupMode::Report, RunState::Checked));
    assert_eq!(run.summary.as_deref(), Some("1 Box: 1 would stop."));
    assert_eq!(notes().await?, vec![(BOX.to_owned(), NoteKind::WouldStop)]);
    assert_eq!(project.state(BOX), Some("running"));
    assert_eq!(ran(&processes, "sc stop"), 0);
    assert_eq!(ran(&processes, "sc start"), 0);
    assert_eq!(ran(&processes, "sc delete"), 0);
    app.assert_database_count("box_jobs", 0).await;
    let unchanged = BoxRecord::find(record.id).await?.expect("the Box");
    assert_eq!((unchanged.work, unchanged.work_checked_at), (None, None));
    let reported = CleanupNote::query().first().await?.expect("a note").why;

    let alice = alice(&app).await;
    app.get("/cleanup")
        .with_cookies_from(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Cleanup/Show")
        .equals("mode", "report")
        .equals("runs.0.notes.0.machine", BOX)
        .equals("runs.0.notes.0.what", "would stop")
        .has_count("boxes", 1)
        .equals("boxes.0.action", "stop")
        .equals("boxes.0.is_due", true)
        .etc();

    app.put("/cleanup/mode")
        .form([("mode", "act")])
        .with_cookies_from(&alice)
        .await;
    let run = run_now(&app).await?;

    assert_eq!((run.mode, run.state), (CleanupMode::Act, RunState::Checked));
    assert_eq!(
        notes().await?,
        vec![
            (BOX.to_owned(), NoteKind::WouldStop),
            (BOX.to_owned(), NoteKind::Stopped)
        ]
    );
    let did = CleanupNote::query()
        .order_by(CleanupNote::id.desc())
        .first()
        .await?
        .expect("a note")
        .why;
    assert_eq!(did, format!("{reported}; its work is pushed"));
    assert_eq!(project.state(BOX), Some("stopped"));
    assert_eq!(project.state("someone-elses-machine"), Some("running"));
    processes.assert_ran(format!("sc stop {PROJECT}/{BOX}").as_str());
    let job = Job::query().first().await?.expect("a stop job");
    assert_eq!(
        (job.kind, job.state, job.user_id),
        (JobKind::Stop, JobState::Done, record.user_id)
    );

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_box_with_work_that_was_not_pushed_is_stopped_and_never_deleted(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 4 * DAY).await?;
    let project = Project::with("running", "Work: not pushed\n", t3_down());
    let processes = sc(&project);

    run_now(&app).await?;

    assert_eq!(project.state(BOX), Some("stopped"));
    let note = CleanupNote::query().first().await?.expect("a note");
    assert_eq!(note.what, NoteKind::Stopped);
    assert!(
        note.why.ends_with("it holds work that was not pushed, so it is kept"),
        "{}",
        note.why
    );
    assert_eq!(
        BoxRecord::find(record.id).await?.expect("the Box").work,
        Some(Work::NotPushed)
    );

    for days in [7, 30, 400] {
        app.travel_to(record.launched_at + ((4 + days) * DAY).hours());
        let run = run_now(&app).await?;
        assert_eq!(
            run.summary.as_deref(),
            Some("1 Box: nothing to do."),
            "after {days} days"
        );
    }
    assert_eq!(ran(&processes, "sc delete"), 0);
    assert_eq!(ran(&processes, "sc start"), 0);
    assert_eq!(project.state(BOX), Some("stopped"));
    app.assert_database_count("archives", 0).await;
    let alice = alice(&app).await;
    app.get("/cleanup")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("boxes.0.action", "keep")
        .equals("boxes.0.why", "it holds work that was not pushed")
        .etc();

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_stopped_box_with_its_work_pushed_is_archived_and_deleted_after_the_wait(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 29 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", t3_down());
    let processes = sc(&project);

    let run = run_now(&app).await?;
    assert_eq!(run.summary.as_deref(), Some("1 Box: nothing to do."));
    assert_eq!(project.state(BOX), Some("stopped"));

    app.travel(DAY.hours());
    let run = run_now(&app).await?;

    assert_eq!(run.summary.as_deref(), Some("1 Box: 1 delete started."));
    assert_eq!(project.state(BOX), None);
    assert_eq!(ran(&processes, "sc delete"), 1);
    assert!(BoxRecord::find(record.id).await?.is_none());
    let archive = Archive::query().first().await?.expect("its archive");
    assert!(archive.deleted_at.is_some());
    let job = Job::query().first().await?.expect("a delete job");
    assert_eq!(
        (job.kind, job.state, job.user_id),
        (JobKind::Delete, JobState::Done, record.user_id)
    );

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn cleanups_delete_asks_the_box_again_and_keeps_one_with_new_work(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    // Someone started the Box outside the Kitchen, worked on it and stopped it again: the note
    // on its record still says clean.
    let project = Project::with("stopped", "Work: not pushed\n", t3_down());
    let processes = sc(&project);

    let run = run_now(&app).await?;

    assert_eq!(run.summary.as_deref(), Some("1 Box: 1 delete started."));
    assert_eq!(ran(&processes, "sc delete"), 0);
    assert_eq!(project.state(BOX), Some("stopped"));
    let kept = BoxRecord::find(record.id).await?.expect("the Box stays");
    assert_eq!(kept.work, Some(Work::NotPushed));
    let job = Job::query().first().await?.expect("a delete job");
    assert_eq!((job.kind, job.state), (JobKind::Delete, JobState::Failed));
    assert_eq!(
        job.failure.as_deref(),
        Some("The Box holds work that was not pushed, so Cleanup did not delete it. It stays.")
    );
    assert!(
        Archive::query()
            .filter(Archive::deleted_at.is_not_null())
            .first()
            .await?
            .is_none()
    );

    app.travel((400 * DAY).hours());
    let run = run_now(&app).await?;
    assert_eq!(run.summary.as_deref(), Some("1 Box: nothing to do."));
    assert_eq!(ran(&processes, "sc delete"), 0);

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn cleanups_delete_leaves_a_box_that_runs_when_the_delete_begins(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let bob = User::find(record.user_id).await?.expect("bob");
    let project = Project::with("running", "Work: clean\n", t3_thread("running", 0));
    let processes = sc(&project);

    // The run decided while the Box was stopped; someone started it before the delete began.
    app::actions::delete::start_for_cleanup(&bob, &record).await?;

    assert_eq!(ran(&processes, "sc delete"), 0);
    assert_eq!(ran(&processes, "sc stop"), 0);
    assert_eq!(project.state(BOX), Some("running"));
    let job = Job::query().first().await?.expect("a delete job");
    assert_eq!(
        job.failure.as_deref(),
        Some("Cleanup deletes only a stopped Box, and this one runs. It stays.")
    );

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_box_whose_activity_cannot_be_read_is_kept(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    bobs_box(&app, 400 * DAY).await?;

    for (said, why) in [
        (None, "its activity could not be read: the Box did not answer"),
        (
            Some("Sessions: \nT3: refused\n".to_owned()),
            "its activity could not be read: T3 refused the token it issued",
        ),
        (
            Some("Sessions: \nT3: no token\n".to_owned()),
            "its activity could not be read: T3 gave no token",
        ),
        (
            Some("Sessions: \nT3: unknown\n".to_owned()),
            "its activity could not be read: T3 did not answer",
        ),
        (
            Some("Sessions: \nT3: threads\n<html>not json</html>\n".to_owned()),
            "its activity could not be read: T3 answered something the Kitchen cannot read",
        ),
        (
            Some("Sessions: \nT3: threads\n{\"projects\": []}\n".to_owned()),
            "its activity could not be read: T3 answered something the Kitchen cannot read",
        ),
        (
            Some(
                "Sessions: \nT3: threads\n{\"threads\": [{\"status\": \"idle\", \"createdAt\": 1796119200000}]}\n"
                    .to_owned(),
            ),
            "its activity could not be read: T3 answered something the Kitchen cannot read",
        ),
        (
            Some("motd: welcome\n".to_owned()),
            "its activity could not be read: the Box did not say whether T3 runs",
        ),
    ] {
        let project = Project::with("running", "Work: clean\n", said);
        let processes = sc(&project);

        let run = run_now(&app).await?;

        assert_eq!(run.summary.as_deref(), Some("1 Box: nothing to do."), "{why}");
        assert_eq!(ran(&processes, "sc stop"), 0, "{why}");
        assert_eq!(project.state(BOX), Some("running"), "{why}");
        let alice = alice(&app).await;
        app.get("/cleanup")
            .with_cookies_from(&alice)
            .await
            .assert_inertia()
            .equals("boxes.0.action", "keep")
            .equals("boxes.0.why", why)
            .etc();
    }
    app.assert_database_count("box_jobs", 0).await;

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_box_whose_thread_waits_on_background_tasks_is_in_use(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    bobs_box(&app, 400 * DAY).await?;
    let at = ago(300 * DAY).to_string();
    let shell = |tasks: Value| {
        Some(format!(
            "Sessions: \nT3: threads\n{}\n",
            json!({ "threads": [{ "status": "completed", "createdAt": at, "latestUserMessageAt": at,
                "pendingBackgroundTasks": tasks }] })
        ))
    };
    let project = Project::with("running", "Work: clean\n", shell(json!([{"kind": "subagent"}])));
    let processes = sc(&project);

    run_now(&app).await?;
    assert_eq!(ran(&processes, "sc stop"), 0);
    let alice = alice(&app).await;
    app.get("/cleanup")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("boxes.0.action", "keep")
        .equals("boxes.0.why", "an agent is working on it")
        .etc();

    // Once the tasks are done the thread is settled, and so the Box is stopped, as any idle one.
    project.change(BOX, |machine| machine.activity = shell(json!([])));
    app.travel((2 * DAY).hours());
    run_now(&app).await?;
    app.travel((2 * DAY).hours());
    let run = run_now(&app).await?;
    assert_eq!(run.summary.as_deref(), Some("1 Box: 1 stopped."));

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_box_is_stopped_only_once_nobody_used_it_for_the_idle_time(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let start = Timestamp::from(laravel::now());
    bobs_box(&app, 100 * DAY).await?;
    let project = Project::with("running", "Work: clean\n", t3_thread("running", 50 * DAY));
    let processes = sc(&project);

    // An agent works: the Box is in use now, however old its threads' stamps are.
    run_now(&app).await?;
    assert_eq!(ran(&processes, "sc stop"), 0);

    // The agent ended. The Box counts as used until the run that saw it working.
    app.travel_to(start + (2 * DAY).hours());
    project.change(BOX, |machine| machine.activity = t3_thread("idle", 52 * DAY));
    run_now(&app).await?;
    assert_eq!(ran(&processes, "sc stop"), 0);

    // A person wrote in a thread a day later, which T3 knows.
    app.travel_to(start + (4 * DAY).hours());
    project.change(BOX, |machine| machine.activity = t3_thread("idle", DAY));
    run_now(&app).await?;
    assert_eq!(ran(&processes, "sc stop"), 0);

    // T3 is down, and an agent session in a terminal was written a day ago.
    app.travel_to(start + (7 * DAY).hours());
    let session = ago(DAY).as_second();
    project.change(BOX, |machine| {
        machine.activity = Some(format!("Sessions: {session}\nT3: down\n"));
    });
    run_now(&app).await?;
    assert_eq!(ran(&processes, "sc stop"), 0);

    app.travel_to(start + (9 * DAY).hours());
    project.change(BOX, |machine| machine.activity = t3_down());
    let run = run_now(&app).await?;
    assert_eq!(run.summary.as_deref(), Some("1 Box: 1 stopped."));
    assert_eq!(project.state(BOX), Some("stopped"));

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_work_note_from_before_the_box_last_ran_does_not_count(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let start = Timestamp::from(laravel::now());
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, DAY).await?;
    // Someone started the Box outside the Kitchen, and a run sees it running.
    let project = Project::with("running", "Work: not pushed\n", t3_thread("running", 0));
    let processes = sc(&project);
    run_now(&app).await?;

    // It stops outside the Kitchen, so nobody looks at its work.
    project.change(BOX, |machine| machine.state = "stopped");
    app.travel_to(start + (60 * DAY).hours());
    let run = run_now(&app).await?;

    assert_eq!(run.summary.as_deref(), Some("1 Box: nothing to do."));
    assert_eq!(ran(&processes, "sc start"), 0);
    assert_eq!(ran(&processes, "sc delete"), 0);
    app.assert_database_count("box_jobs", 0).await;
    let alice = alice(&app).await;
    app.get("/cleanup")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals(
            "boxes.0.why",
            "nobody looked for work that was not pushed when it stopped",
        )
        .etc();

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_closed_issue_shortens_the_wait_only_when_the_run_can_learn_it(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 8 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", t3_down());
    let processes = sc(&project);

    // The scheduler has no person's token, so it cannot ask GitHub.
    cleanup::start_when_due().await?;
    let run = last_run().await?;
    assert_eq!(
        (run.user_id, run.summary.as_deref()),
        (None, Some("1 Box: nothing to do."))
    );
    assert_eq!(
        BoxWatch::first_where(BoxWatch::machine.eq(BOX))
            .await?
            .expect("a watch")
            .target_state,
        None
    );

    // A Kitchen admin who cannot read the repository learns nothing either.
    let blind = sign_in(&app, "alice", &[]).await;
    app.post("/cleanup/runs").with_cookies_from(&blind).await;
    assert_eq!(last_run().await?.summary.as_deref(), Some("1 Box: nothing to do."));

    // One who can read it sees the issue open: the long wait holds.
    run_now(&app).await?;
    assert_eq!(
        BoxWatch::first_where(BoxWatch::machine.eq(BOX))
            .await?
            .expect("a watch")
            .target_state,
        Some(TargetState::Open)
    );
    assert_eq!(ran(&processes, "sc delete"), 0);

    // The issue is closed, and the admin's run learns it.
    let seeing = sign_in(
        &app,
        "alice",
        &[
            ("read", "moyn-dev/kitchen"),
            ("issues", "moyn-dev/kitchen#7"),
            ("closed", "moyn-dev/kitchen#7"),
        ],
    )
    .await;
    app.post("/cleanup/runs").with_cookies_from(&seeing).await;

    let run = last_run().await?;
    assert_eq!(run.summary.as_deref(), Some("1 Box: 1 delete started."));
    let note = CleanupNote::query().first().await?.expect("a note");
    assert!(note.why.contains("its work pushed, its issue closed"), "{}", note.why);
    assert_eq!(project.state(BOX), None);

    Ok(())
}

/// GitHub as the Kitchen's own App sees it: installed on the organization, with issue 7 as given.
fn github_for_the_app(issue: impl Into<client::FakeHandler>) -> client::HttpFake {
    client::fake()
        .with(
            "api.github.com/app/installations?*",
            json!([{
                "id": 77,
                "account": { "login": "moyn-dev" },
                "repository_selection": "all",
                "permissions": github_app::granted(),
                "suspended_at": null,
            }]),
        )
        .with(
            "api.github.com/app/installations/77/access_tokens",
            client::response()
                .status(201)
                .json(json!({ "token": "ghs_the_apps_own_0123456789abcd", "expires_at": "2099-01-01T00:00:00Z" })),
        )
        .with("api.github.com/repos/moyn-dev/kitchen/issues/7", issue)
        .prevent_stray_requests()
}

async fn watched_state() -> laravel::Result<Option<TargetState>> {
    Ok(BoxWatch::first_where(BoxWatch::machine.eq(BOX))
        .await?
        .expect("a watch")
        .target_state)
}

#[laravel::test(app = acting_app)]
async fn a_scheduled_run_learns_a_closed_issue_from_the_kitchens_own_github_app(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 8 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", t3_down());
    let processes = sc(&project);

    // No App: the scheduler cannot ask, and the Box waits the longer time.
    cleanup::start_when_due().await?;
    assert_eq!(last_run().await?.summary.as_deref(), Some("1 Box: nothing to do."));
    assert_eq!(watched_state().await?, None);

    // An App, and a GitHub that fails: still not known, still kept.
    github_app::stored_app().await?;
    {
        let _github = github_for_the_app(500);
        app.travel(DAY.hours());
        cleanup::start_when_due().await?;
    }
    assert_eq!(last_run().await?.summary.as_deref(), Some("1 Box: nothing to do."));
    assert_eq!(watched_state().await?, None);
    assert_eq!(ran(&processes, "sc delete"), 0);

    // The App reads the issue as closed: the shorter wait is over.
    let github = github_for_the_app(json!({ "number": 7, "title": "Delete a Box", "state": "closed" }));
    app.travel(DAY.hours());
    cleanup::start_when_due().await?;

    let run = last_run().await?;
    assert_eq!(
        (run.user_id, run.summary.as_deref()),
        (None, Some("1 Box: 1 delete started."))
    );
    let note = CleanupNote::query().first().await?.expect("a note");
    assert!(note.why.contains("its work pushed, its issue closed"), "{}", note.why);
    assert_eq!(project.state(BOX), None);
    github.assert_sent(|request| {
        request.url().ends_with("/repos/moyn-dev/kitchen/issues/7")
            && request.has_header("authorization", "Bearer ghs_the_apps_own_0123456789abcd")
    });

    Ok(())
}

#[laravel::test(app = fresh_app)]
async fn only_a_kitchen_admin_changes_the_mode_or_starts_a_run(app: Application) -> laravel::Result<()> {
    bobs_box(&app, DAY).await?;
    let project = Project::with("running", "Work: clean\n", t3_down());
    let _processes = sc(&project);
    let bob = sign_in(&app, "bob", &[("read", "moyn-dev/kitchen")]).await;

    app.get("/cleanup")
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Cleanup/Show")
        .equals("mode", "off")
        .equals("can_administer", false)
        .equals("rules.idle_days", "3")
        .equals("rules.stopped_days", "30")
        .equals("rules.closed_days", "7")
        .equals("rules.every_hours", "24")
        .has_count("runs", 0)
        .etc();
    app.put("/cleanup/mode")
        .form([("mode", "act")])
        .with_cookies_from(&bob)
        .await
        .assert_forbidden();
    app.post("/cleanup/runs")
        .with_cookies_from(&bob)
        .await
        .assert_forbidden();
    assert_eq!(cleanup::mode().await?, CleanupMode::Off);
    app.assert_database_count("cleanup_runs", 0).await;
    app.assert_database_count("kitchen_settings", 0).await;

    app.get("/cleanup").await.assert_redirect();
    app.put("/cleanup/mode").form([("mode", "act")]).await;
    assert_eq!(cleanup::mode().await?, CleanupMode::Off);

    let alice = alice(&app).await;
    app.put("/cleanup/mode")
        .form([("mode", "everything")])
        .with_cookies_from(&alice)
        .await;
    assert_eq!(cleanup::mode().await?, CleanupMode::Off);
    app.put("/cleanup/mode")
        .form([("mode", "report")])
        .with_cookies_from(&alice)
        .await;
    assert_eq!(cleanup::mode().await?, CleanupMode::Report);
    app.get("/cleanup")
        .with_cookies_from(&alice)
        .await
        .assert_inertia()
        .equals("mode", "report")
        .equals("mode_set_by", "alice")
        .equals("can_administer", true)
        .etc();

    Ok(())
}

#[laravel::test(app = fresh_app)]
async fn a_fresh_deploy_is_off_and_runs_nothing(app: Application) -> laravel::Result<()> {
    bobs_box(&app, 400 * DAY).await?;
    let processes = process::fake().prevent_stray_processes();

    assert_eq!(cleanup::mode().await?, CleanupMode::Off);
    assert!(!cleanup::due().await?);
    cleanup::start_when_due().await?;
    let alice = alice(&app).await;
    app.post("/cleanup/runs").with_cookies_from(&alice).await;

    app.assert_database_count("cleanup_runs", 0).await;
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn the_mode_a_kitchen_admin_sets_wins_over_the_deploys(app: Application) -> laravel::Result<()> {
    bobs_box(&app, 400 * DAY).await?;
    let processes = process::fake().prevent_stray_processes();
    assert_eq!(cleanup::mode().await?, CleanupMode::Act);

    let alice = alice(&app).await;
    app.put("/cleanup/mode")
        .form([("mode", "off")])
        .with_cookies_from(&alice)
        .await;

    assert_eq!(cleanup::mode().await?, CleanupMode::Off);
    cleanup::start_when_due().await?;
    app.assert_database_count("cleanup_runs", 0).await;
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = reporting_app)]
async fn the_scheduler_starts_a_run_when_the_last_one_is_long_enough_ago(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let _processes = sc(&Project::default());

    cleanup::start_when_due().await?;
    app.assert_database_count("cleanup_runs", 1).await;
    assert_eq!(last_run().await?.summary.as_deref(), Some("0 Boxes: nothing to do."));

    app.travel(23.hours());
    cleanup::start_when_due().await?;
    app.assert_database_count("cleanup_runs", 1).await;

    app.travel(1.hours());
    cleanup::start_when_due().await?;
    app.assert_database_count("cleanup_runs", 2).await;

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_run_leaves_a_busy_box_alone_and_skips_when_sandcastle_does_not_answer(
    app: Application,
) -> laravel::Result<()> {
    app.freeze_time();
    let record = bobs_box(&app, 400 * DAY).await?;
    let bob = User::find(record.user_id).await?.expect("bob");
    let project = Project::with("running", "Work: clean\n", t3_down());
    let processes = sc(&project);
    app::actions::jobs::start(
        JobKind::Launch,
        &record.name()?,
        "moyn-dev",
        "kitchen",
        &bob,
        record.audience(),
    )
    .await?;

    let run = run_now(&app).await?;

    assert_eq!(run.summary.as_deref(), Some("0 Boxes: nothing to do."));
    assert_eq!(ran(&processes, "sc stop"), 0);
    assert_eq!(ran(&processes, "bash -s"), 0);
    drop(processes);

    let _down = process::fake()
        .with("sc ls --json *", process::result().exit_code(1))
        .prevent_stray_processes();
    let run = run_now(&app).await?;
    assert_eq!(
        (run.state, run.summary.as_deref()),
        (RunState::Skipped, Some("Sandcastle did not list the Boxes."))
    );

    Ok(())
}

#[laravel::test(app = reporting_app)]
async fn a_person_who_cannot_read_the_repository_sees_no_box_of_it(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    bobs_box(&app, 4 * DAY).await?;
    let project = Project::with("running", "Work: clean\n", t3_down());
    let _processes = sc(&project);
    run_now(&app).await?;

    let dave = sign_in(&app, "dave", &[]).await;
    app.get("/cleanup")
        .with_cookies_from(&dave)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("runs.0.summary", "1 Box: 1 would stop.")
        .has_count("runs.0.notes", 0)
        .has_count("boxes", 0)
        .etc();
    let carol = sign_in(&app, "carol", &[("read", "moyn-dev/kitchen")]).await;
    app.get("/cleanup")
        .with_cookies_from(&carol)
        .await
        .assert_inertia()
        .has_count("runs.0.notes", 1)
        .has_count("boxes", 1)
        .etc();

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn one_run_at_a_time(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let _processes = sc(&Project::default());
    create!(CleanupRun {
        mode: CleanupMode::Act,
        state: RunState::Running,
        started_at: laravel::now(),
    })
    .await?;

    assert!(!cleanup::due().await?);
    let alice = alice(&app).await;
    app.post("/cleanup/runs").with_cookies_from(&alice).await;
    app.assert_database_count("cleanup_runs", 1).await;

    // A run whose worker died is given up by the scheduler itself, and the next one starts
    // when its time has come.
    app.travel(91.minutes());
    cleanup::start_when_due().await?;
    assert_eq!(last_run().await?.state, RunState::Failed);
    app.travel(24.hours());
    cleanup::start_when_due().await?;
    let runs = CleanupRun::query().order_by(CleanupRun::id.asc()).get().await?;
    assert_eq!(
        runs.iter().map(|run| (run.state, run.user_id)).collect::<Vec<_>>(),
        vec![(RunState::Failed, None), (RunState::Checked, None)]
    );

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_delete_cleanup_queued_obeys_a_mode_that_was_turned_down_since(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let bob = User::find(record.user_id).await?.expect("bob");
    let project = Project::with("stopped", "Work: clean\n", None);
    let processes = sc(&project);

    for mode in ["off", "report"] {
        let alice = alice(&app).await;
        app.put("/cleanup/mode")
            .form([("mode", mode)])
            .with_cookies_from(&alice)
            .await;

        // The delete a run queued while Cleanup was on reaches the worker only now.
        app::actions::delete::start_for_cleanup(&bob, &record).await?;

        let job = Job::query()
            .order_by(Job::id.desc())
            .first()
            .await?
            .expect("a delete job");
        assert_eq!(
            job.failure.as_deref(),
            Some("Cleanup was turned off or set to only report, so it did not delete the Box. It stays."),
            "{mode}"
        );
    }
    processes.assert_nothing_ran();
    assert_eq!(project.state(BOX), Some("stopped"));

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn cleanups_delete_keeps_a_box_that_was_relaunched_or_used_since_its_stop(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let bob = User::find(record.user_id).await?.expect("bob");
    // Someone started the Box outside the Kitchen yesterday, ran an agent, pushed and stopped it.
    let yesterday = ago(DAY).as_second();
    let project = Project::with(
        "stopped",
        "Work: clean\n",
        Some(format!("Sessions: {yesterday}\nT3: down\n")),
    );
    let processes = sc(&project);

    let run = run_now(&app).await?;

    assert_eq!(run.summary.as_deref(), Some("1 Box: 1 delete started."));
    assert_eq!(ran(&processes, "sc delete"), 0);
    assert_eq!(project.state(BOX), Some("stopped"));
    let job = Job::query().first().await?.expect("a delete job");
    assert_eq!(
        job.failure.as_deref(),
        Some("Someone used the Box after it was stopped, so Cleanup did not delete it. It stays.")
    );
    // Its wait starts again from the note the delete just took.
    let kept = BoxRecord::find(record.id).await?.expect("the Box stays");
    assert_eq!(kept.work_since_launch(), Some(Work::Clean));
    assert_eq!(
        kept.work_checked_at.map(|at| at.as_second()),
        Some(Timestamp::from(laravel::now()).as_second())
    );
    app.travel((29 * DAY).hours());
    assert_eq!(run_now(&app).await?.summary.as_deref(), Some("1 Box: nothing to do."));

    // A delete that waited in the queue while the launcher launched the Box again.
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        launched_at: laravel::now(),
    })
    .await?;
    drop(processes);
    let processes = sc(&project);
    app::actions::delete::start_for_cleanup(&bob, &record).await?;
    let job = Job::query()
        .order_by(Job::id.desc())
        .first()
        .await?
        .expect("a delete job");
    assert_eq!(
        job.failure.as_deref(),
        Some("The Box was launched or stopped again since Cleanup decided, so Cleanup did not delete it. It stays.")
    );
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn cleanups_delete_keeps_a_box_whose_activity_it_asked_for_and_could_not_read(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;

    for (said, why) in [
        (None, "the Box did not answer"),
        (
            Some("Sessions: \nT3: refused\n".to_owned()),
            "T3 refused the token it issued",
        ),
    ] {
        let project = Project::with("stopped", "Work: clean\n", said);
        let processes = sc(&project);

        let run = run_now(&app).await?;

        assert_eq!(run.summary.as_deref(), Some("1 Box: 1 delete started."), "{why}");
        assert_eq!(ran(&processes, "sc delete"), 0, "{why}");
        assert_eq!(ran(&processes, "kitchen-archive.tar"), 0, "{why}");
        assert_eq!(project.state(BOX), Some("stopped"), "{why}");
        let job = Job::query()
            .order_by(Job::id.desc())
            .first()
            .await?
            .expect("a delete job");
        assert_eq!(
            job.failure.as_deref(),
            Some(
                "The Box's activity could not be read, so Cleanup did not delete it. It stays; the next run asks again."
            ),
            "{why}"
        );
        let alice = alice(&app).await;
        app.get(format!("/jobs/{}", job.id))
            .with_cookies_from(&alice)
            .await
            .assert_see(&format!("its activity could not be read: {why}"));
        app.assert_database_count("archives", 0).await;
    }
    let kept = BoxRecord::find(record.id).await?.expect("the Box stays");
    assert_eq!(
        kept.work_checked_at.map(|at| at.as_second()),
        Some(ago(31 * DAY).as_second()),
        "the wait is not started again, so the next run asks again"
    );

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_box_cleanup_started_for_a_delete_that_failed_is_stopped_again(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", t3_down());
    project.change(BOX, |machine| machine.packs = false);
    let processes = sc(&project);

    run_now(&app).await?;

    assert_eq!(ran(&processes, "sc start"), 1);
    assert_eq!(ran(&processes, "sc delete"), 0);
    assert_eq!(project.state(BOX), Some("stopped"));
    let job = Job::query().first().await?.expect("a delete job");
    assert_eq!(
        job.failure.as_deref(),
        Some("The Box could not pack its sessions. It stays, with them.")
    );

    Ok(())
}

#[laravel::test(app = reporting_app)]
async fn a_box_that_stopped_during_the_run_is_not_asked_and_so_not_started(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    bobs_box(&app, 4 * DAY).await?;
    let bob = User::first_where(User::login.eq("bob")).await?.expect("bob");
    create!(BoxRecord {
        machine: "bob-kitchen-8",
        user_id: bob.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 8_u64,
        branch: "issues/8",
        title: "Another",
        launched_at: ago(4 * DAY),
    })
    .await?;
    let project = Project::with("running", "Work: clean\n", t3_down());
    project.add("bob-kitchen-8", "running", "Work: clean\n", t3_down());
    // While the run reads the first Box, the second is stopped outside the Kitchen.
    project.change(BOX, |machine| machine.stops_meanwhile = Some("bob-kitchen-8"));
    let processes = sc(&project);

    let run = run_now(&app).await?;

    assert_eq!(run.summary.as_deref(), Some("2 Boxes: 1 would stop."));
    assert_eq!(ran(&processes, &format!("{PROJECT}/bob-kitchen-8")), 0);
    assert_eq!(project.state("bob-kitchen-8"), Some("stopped"));

    Ok(())
}

fn never_app() -> Application {
    app_with(&[("KITCHEN_CLEANUP", "act"), ("KITCHEN_CLEANUP_STOPPED_DAYS", "3000000")])
}

#[laravel::test(app = never_app)]
async fn a_wait_the_kitchen_cannot_keep_stops_cleanup_and_says_so(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let record = bobs_box(&app, 400 * DAY).await?;
    stopped_with(&record, Work::Clean, 399 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", None);
    let processes = sc(&project);

    let run = run_now(&app).await?;

    assert_eq!(run.state, RunState::Failed);
    assert_eq!(ran(&processes, "sc start"), 0);
    assert_eq!(ran(&processes, "sc delete"), 0);
    let alice = alice(&app).await;
    app.get("/cleanup")
        .with_cookies_from(&alice)
        .await
        .assert_ok()
        .assert_inertia()
        .equals(
            "rules.error",
            "KITCHEN_CLEANUP_STOPPED_DAYS must be a number above 0 and at most 36500, got \"3000000\"",
        )
        .has_count("boxes", 0)
        .etc();

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_stored_mode_that_is_no_mode_is_off(app: Application) -> laravel::Result<()> {
    bobs_box(&app, 400 * DAY).await?;
    let processes = process::fake().prevent_stray_processes();
    create!(Setting {
        name: "cleanup",
        value: "everything",
    })
    .await?;

    assert_eq!(cleanup::mode().await?, CleanupMode::Off);
    cleanup::start_when_due().await?;
    processes.assert_nothing_ran();

    Ok(())
}

/// The scheduler's next run, a day and an hour after the last.
async fn scheduled_run(app: &Application) -> laravel::Result<CleanupRun> {
    app.travel(25.hours());
    let before = last_run().await?.id;
    cleanup::start_when_due().await?;
    let run = last_run().await?;
    assert_ne!(run.id, before, "the scheduler started no run");

    Ok(run)
}

async fn outlook_of_the_box(app: &Application) -> TestResponse {
    let alice = alice(app).await;
    app.get("/cleanup").with_cookies_from(&alice).await
}

const NEEDS_A_PERSON: &str = "needs a person: activity could not be read (the Box did not answer)";

#[laravel::test(app = acting_app)]
async fn after_three_failed_readings_in_a_row_cleanup_stops_asking_until_an_admin_says_so(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", None);
    let processes = sc(&project);

    run_now(&app).await?;
    assert_eq!(ran(&processes, "sc start"), 1);
    outlook_of_the_box(&app)
        .await
        .assert_inertia()
        .equals("boxes.0.action", "delete")
        .equals("boxes.0.needs_person", false)
        .etc();
    scheduled_run(&app).await?;
    scheduled_run(&app).await?;
    assert_eq!(ran(&processes, "sc start"), 3);
    assert_eq!(ran(&processes, "sc stop"), 3);

    let fourth = scheduled_run(&app).await?;

    assert_eq!(fourth.summary.as_deref(), Some("1 Box: nothing to do."));
    assert_eq!(ran(&processes, "sc start"), 3, "the fourth run started the Box");
    assert_eq!(ran(&processes, "sc delete"), 0);
    assert_eq!(project.state(BOX), Some("stopped"));
    app.assert_database_count("boxes", 1).await;
    outlook_of_the_box(&app)
        .await
        .assert_inertia()
        .equals("boxes.0.machine", BOX)
        .equals("boxes.0.action", "keep")
        .equals("boxes.0.why", NEEDS_A_PERSON)
        .equals("boxes.0.needs_person", true)
        .etc();

    let bob = sign_in(&app, "bob", &[("read", "moyn-dev/kitchen")]).await;
    app.post(format!("/cleanup/boxes/{BOX}/runs"))
        .with_cookies_from(&bob)
        .await
        .assert_forbidden();
    assert_eq!(ran(&processes, "sc start"), 3);

    let alice = alice(&app).await;
    app.post(format!("/cleanup/boxes/{BOX}/runs"))
        .with_cookies_from(&alice)
        .await
        .assert_redirect_to("/cleanup");

    assert_eq!(ran(&processes, "sc start"), 4, "the admin's run asked the Box again");
    assert_eq!(project.state(BOX), Some("stopped"));
    outlook_of_the_box(&app)
        .await
        .assert_inertia()
        .equals("boxes.0.action", "delete")
        .equals("boxes.0.needs_person", false)
        .etc();

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_launch_or_a_reading_that_works_starts_the_count_of_failed_readings_again(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", None);
    let processes = sc(&project);

    run_now(&app).await?;
    scheduled_run(&app).await?;
    assert_eq!(ran(&processes, "sc start"), 2);
    // The Box answers once: someone used it after its stop, so its wait starts again.
    project.change(BOX, |machine| machine.activity = t3_thread("idle", 0));
    scheduled_run(&app).await?;
    assert_eq!(ran(&processes, "sc start"), 3);
    app.assert_database_count("boxes", 1).await;

    project.change(BOX, |machine| machine.activity = None);
    app.travel((31 * DAY).hours());
    cleanup::start_when_due().await?;
    scheduled_run(&app).await?;
    scheduled_run(&app).await?;
    assert_eq!(
        ran(&processes, "sc start"),
        6,
        "two failed readings before the one that worked do not count"
    );
    scheduled_run(&app).await?;
    assert_eq!(ran(&processes, "sc start"), 6);
    outlook_of_the_box(&app)
        .await
        .assert_inertia()
        .equals("boxes.0.why", NEEDS_A_PERSON)
        .etc();

    // Bob launches the Box again and stops it with its work pushed.
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        launched_at: laravel::now(),
    })
    .await?;
    app.travel(1.hours());
    stopped_with(&record, Work::Clean, 0).await?;
    app.travel((31 * DAY).hours());
    cleanup::start_when_due().await?;

    assert_eq!(ran(&processes, "sc start"), 7, "a launch starts the count again");

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_box_that_cannot_be_started_counts_as_not_read_and_cleanup_stops_asking(
    app: Application,
) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", t3_thread("idle", 48));
    project.change(BOX, |machine| machine.starts = false);
    let processes = sc(&project);

    run_now(&app).await?;
    scheduled_run(&app).await?;
    scheduled_run(&app).await?;
    assert_eq!(ran(&processes, "sc start"), 3);

    let fourth = scheduled_run(&app).await?;

    assert_eq!(fourth.summary.as_deref(), Some("1 Box: nothing to do."));
    assert_eq!(ran(&processes, "sc start"), 3, "the fourth run started the Box");
    assert_eq!(ran(&processes, "sc delete"), 0);
    app.assert_database_count("boxes", 1).await;
    outlook_of_the_box(&app)
        .await
        .assert_inertia()
        .equals("boxes.0.action", "keep")
        .equals(
            "boxes.0.why",
            "needs a person: activity could not be read (the Box could not be started)",
        )
        .equals("boxes.0.needs_person", true)
        .etc();

    Ok(())
}

/// The delete asks a Box that was just started for a minute whether it answers, so this test
/// takes that minute. Two failed readings are on the record already; this is the third.
#[laravel::test(app = acting_app)]
async fn a_box_that_never_answers_counts_as_not_read_too(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", None);
    let processes = sc(&project);
    run_now(&app).await?;
    scheduled_run(&app).await?;
    project.change(BOX, |machine| machine.answers = false);

    scheduled_run(&app).await?;

    assert_eq!(ran(&processes, "sc start"), 3);
    assert_eq!(ran(&processes, "sc delete"), 0);
    assert_eq!(project.state(BOX), Some("stopped"));
    outlook_of_the_box(&app)
        .await
        .assert_inertia()
        .equals("boxes.0.action", "keep")
        .equals(
            "boxes.0.why",
            "needs a person: activity could not be read (the Box did not answer `sc connect`)",
        )
        .equals("boxes.0.needs_person", true)
        .etc();
    scheduled_run(&app).await?;
    assert_eq!(ran(&processes, "sc start"), 3, "the next run started the Box");

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn an_admin_has_cleanup_ask_again_only_a_box_they_may_see(app: Application) -> laravel::Result<()> {
    let _disk = storage::fake("local")?;
    app.freeze_time();
    let record = bobs_box(&app, 40 * DAY).await?;
    stopped_with(&record, Work::Clean, 31 * DAY).await?;
    let project = Project::with("stopped", "Work: clean\n", None);
    let processes = sc(&project);
    run_now(&app).await?;
    scheduled_run(&app).await?;
    scheduled_run(&app).await?;
    let runs = CleanupRun::query().count().await?;

    // Alice is a Kitchen admin, and here GitHub does not let her read the Box's repository.
    let elsewhere = sign_in(&app, "alice", &[("read", "moyn-dev/elsewhere")]).await;
    app.post(format!("/cleanup/boxes/{BOX}/runs"))
        .with_cookies_from(&elsewhere)
        .await
        .assert_not_found();
    let alice = alice(&app).await;
    app.post("/cleanup/boxes/no-such-box/runs")
        .with_cookies_from(&alice)
        .await
        .assert_not_found();

    assert_eq!(
        CleanupRun::query().count().await?,
        runs,
        "a refused request started a run"
    );
    assert_eq!(ran(&processes, "sc start"), 3);
    outlook_of_the_box(&app)
        .await
        .assert_inertia()
        .equals("boxes.0.why", NEEDS_A_PERSON)
        .equals("boxes.0.needs_person", true)
        .etc();

    Ok(())
}

/// How many notes of the last run and how many Boxes `/cleanup` names to the person.
async fn cleanup_names(app: &Application, person: &TestResponse, notes: usize, boxes: usize) {
    app.get("/cleanup")
        .with_cookies_from(person)
        .await
        .assert_ok()
        .assert_inertia()
        .has_count("runs.0.notes", notes)
        .has_count("boxes", boxes)
        .etc();
}

/// A note names its Box and is kept longer than the Box, so the rule holds for the note too.
#[laravel::test(app = reporting_app)]
async fn a_box_that_asked_for_siblings_is_named_to_its_launcher_alone(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let record = bobs_box(&app, 4 * DAY).await?;
    let siblings = app::actions::launch::Siblings::of(&["studio"]).unwrap();
    app::actions::box_github::note_asked(&record, &siblings).await?;
    let project = Project::with("running", "Work: clean\n", t3_down());
    let _processes = sc(&project);
    run_now(&app).await?;

    let carol = sign_in(&app, "carol", &[("admin", "moyn-dev/kitchen")]).await;
    cleanup_names(&app, &carol, 0, 0).await;
    let bob = sign_in(&app, "bob", &[("read", "moyn-dev/kitchen")]).await;
    cleanup_names(&app, &bob, 1, 1).await;

    // The Box is deleted: its archive keeps the fact, and the note about it is still there.
    create!(Archive {
        file: format!("{BOX}.tar.zst"),
        machine: BOX,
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
        deleted_at: laravel::now(),
        launcher_alone: true,
    })
    .await?;
    record.delete().await?;
    cleanup_names(&app, &carol, 0, 0).await;

    Ok(())
}
