//! A Workstation's links on its Boxes end (ADR-0008, decisions 3, 15 and 16): at its removal, when
//! its person leaves, and at every reconcile after a rule, a Box's choice or the access changed.
//! A fake T3 on each Box keeps its sessions and pairings, so the revocations can be read back.

mod support;

use std::sync::atomic::{AtomicU32, Ordering};

use app::actions::membership;
use app::actions::workstation_links;
use app::actions::workstation_sign_ups::{self, Poll};
use app::actions::workstations::{self, Access, LinkChoice};
use app::models::{BoxRecord, User, Workstation, WorkstationLink};
use laravel::db;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;
use laravel::db::sqlx::{self, ConnectOptions, Connection};
use laravel::model::update;
use laravel::testing::prelude::*;
use support::cli::*;
use support::workstations::*;

const MACHINE: &str = "bob-kitchen-7";

fn bob() -> Person {
    Person::new("bob")
}

/// A Box of bob's on his Workstation's list, running, with a link session from a redeemed code
/// whose window has closed by both clocks.
struct Linked {
    project: Project,
    key: String,
    workstation: Workstation,
    record: BoxRecord,
}

async fn linked(app: &Application, project: Project, access: &str) -> laravel::Result<Linked> {
    let browser = sign_in(app, &bob()).await;
    let (key, workstation) = workstation_of(app, &browser, access).await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let record = choose(&record, &workstation).await;
    project.run(MACHINE);
    pairing(app, &key, &record, false).await.assert_ok();
    project.redeem(MACHINE, "link-session");
    pass_the_window(app, &project);

    Ok(Linked {
        project,
        key,
        workstation,
        record,
    })
}

fn pass_the_window(app: &Application, project: &Project) {
    app.travel(3.minutes());
    project.advance(180);
}

async fn links_of(record: &BoxRecord) -> laravel::Result<Vec<WorkstationLink>> {
    WorkstationLink::query()
        .filter(WorkstationLink::box_id.eq(record.id))
        .get()
        .await
}

async fn set_choice(record: &BoxRecord, choice: LinkChoice) -> laravel::Result<()> {
    let mut record = BoxRecord::find(record.id).await?.expect("the Box");
    let (stored, id) = choice.columns();
    update!(record {
        link_choice: stored,
        link_workstation_id: id,
    })
    .await?;

    Ok(())
}

async fn user(login: &str) -> laravel::Result<User> {
    Ok(User::first_where(User::login.eq(login)).await?.expect("the person"))
}

/// Simulated GitHub is told that the login left: a sign-in as a non-member, which is refused.
async fn leaves(app: &Application, login: &'static str) {
    sign_in(app, &Person::new(login).with("member", "false"))
        .await
        .assert_forbidden();
}

#[laravel::test(app = simulated_app)]
async fn a_removed_workstations_key_fails_at_once_and_its_sessions_end_on_a_running_box(
    app: Application,
) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let Linked {
        project,
        key,
        workstation,
        record,
    } = linked(&app, project, "auto").await?;
    let (stopped, _) = launched_box("bob", "kitchen", 8).await?;
    let stopped = choose(&stopped, &workstation).await;
    project.run("bob-kitchen-8");
    pairing(&app, &key, &stopped, false).await.assert_ok();
    project.redeem("bob-kitchen-8", "stopped-session");
    pass_the_window(&app, &project);
    project.stop("bob-kitchen-8");
    let connects = project.t3("bob-kitchen-8").connects;

    workstations::remove(&workstation).await?;

    ws_get(&app, &key, "/api/workstation/boxes").await.assert_unauthorized();
    let running = project.t3(MACHINE);
    assert_eq!(running.revoked_sessions, ["link-session"]);
    assert!(running.sessions.is_empty());
    assert!(links_of(&record).await?.is_empty(), "the running Box's row is gone");

    let waiting = project.t3("bob-kitchen-8");
    assert_eq!(waiting.connects, connects, "nothing talks to a stopped Box");
    assert_eq!(waiting.sessions.len(), 1, "the revocation waits for the Box to run");
    let kept = links_of(&stopped).await?;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].workstation_id, None);
    assert_eq!(kept[0].was_workstation, workstation.id);
    assert_eq!(
        BoxRecord::find(stopped.id).await?.unwrap().link_to(),
        LinkChoice::DontLink,
        "a choice that named it is Don't link"
    );

    // A start runs the reconcile before anything else talks to the Box.
    project.run("bob-kitchen-8");
    workstation_links::reconcile_started(&stopped).await?;
    assert_eq!(project.t3("bob-kitchen-8").revoked_sessions, ["stopped-session"]);
    assert!(links_of(&stopped).await?.is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_person_who_leaves_loses_their_workstations_and_links_at_the_sweep(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let Linked {
        project, key, record, ..
    } = linked(&app, project, "auto").await?;
    leaves(&app, "bob").await;
    app.travel(6.minutes());
    project.advance(360);

    workstation_links::sweep().await?;

    assert_eq!(Workstation::query().count().await?, 0);
    assert_eq!(project.t3(MACHINE).revoked_sessions, ["link-session"]);
    assert!(links_of(&record).await?.is_empty());
    ws_get(&app, &key, "/api/workstation/boxes").await.assert_unauthorized();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_person_who_leaves_is_cut_off_by_the_workstations_next_request(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let Linked {
        project, key, record, ..
    } = linked(&app, project, "auto").await?;
    leaves(&app, "bob").await;
    app.travel(6.minutes());
    project.advance(360);

    ws_get(&app, &key, "/api/workstation/boxes").await.assert_unauthorized();

    assert_eq!(Workstation::query().count().await?, 0);
    assert_eq!(project.t3(MACHINE).revoked_sessions, ["link-session"]);
    assert!(links_of(&record).await?.is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_changed_choice_ends_the_old_workstations_link_and_a_second_reconcile_changes_nothing(
    app: Application,
) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let Linked { project, record, .. } = linked(&app, project, "auto").await?;
    let bob = user("bob").await?;

    // Two changes before the reconcile end as one.
    set_choice(&record, LinkChoice::Automatic).await?;
    set_choice(&record, LinkChoice::DontLink).await?;
    workstation_links::reconcile_person(&bob).await?;

    let t3 = project.t3(MACHINE);
    assert_eq!(t3.revoked_sessions, ["link-session"]);
    assert!(links_of(&record).await?.is_empty());

    workstation_links::reconcile_person(&bob).await?;
    let again = project.t3(MACHINE);
    assert_eq!(again.revoked_sessions, t3.revoked_sessions);
    assert_eq!(again.connects, t3.connects, "a Box without rows is not asked");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_lowered_access_ends_the_wider_link(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let Linked {
        project,
        workstation,
        record,
        ..
    } = linked(&app, project, "auto").await?;
    let bob = user("bob").await?;

    let mut kept = Workstation::find(workstation.id).await?.unwrap();
    update!(kept { access: Access::Auto }).await?;
    workstation_links::reconcile_person(&bob).await?;
    assert!(
        project.t3(MACHINE).revoked_sessions.is_empty(),
        "the same access ends nothing"
    );
    assert_eq!(links_of(&record).await?.len(), 1);

    update!(kept {
        access: Access::ReadOnly
    })
    .await?;
    workstation_links::reconcile_person(&bob).await?;
    assert_eq!(project.t3(MACHINE).revoked_sessions, ["link-session"]);
    assert!(links_of(&record).await?.is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stale_code_whose_window_is_open_is_revoked_and_its_row_waits_for_the_window(
    app: Application,
) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let record = choose(&record, &workstation).await;
    project.run(MACHINE);
    pairing(&app, &key, &record, false).await.assert_ok();
    let pairing_id = project.t3(MACHINE).pairings[0].0.clone();
    let bob = user("bob").await?;

    set_choice(&record, LinkChoice::DontLink).await?;
    workstation_links::reconcile_person(&bob).await?;

    let t3 = project.t3(MACHINE);
    assert_eq!(t3.revoked_pairings, [pairing_id]);
    assert!(t3.pairings.is_empty());
    let rows = links_of(&record).await?;
    assert_eq!(rows.len(), 1, "the row stays while its window is open");
    assert!(workstation_links::is_open(&rows[0]));

    pass_the_window(&app, &project);
    workstation_links::reconcile(&record).await?;
    assert!(links_of(&record).await?.is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stopped_box_is_not_talked_to_and_keeps_its_rows_until_it_runs(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let Linked { project, record, .. } = linked(&app, project, "auto").await?;
    let bob = user("bob").await?;
    project.stop(MACHINE);
    let connects = project.t3(MACHINE).connects;

    set_choice(&record, LinkChoice::DontLink).await?;
    workstation_links::reconcile_person(&bob).await?;
    workstation_links::sweep().await?;

    assert_eq!(project.t3(MACHINE).connects, connects);
    assert_eq!(links_of(&record).await?.len(), 1);

    project.run(MACHINE);
    workstation_links::sweep().await?;
    assert_eq!(project.t3(MACHINE).revoked_sessions, ["link-session"]);
    assert!(links_of(&record).await?.is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_closed_window_records_the_sessions_it_became(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let Linked { project, record, .. } = linked(&app, project, "auto").await?;
    // A session issued outside the window is not the code's.
    project.with_t3(MACHINE, |t3| {
        t3.sessions
            .push(("phone".to_owned(), 0, vec!["orchestration:read".to_owned()]))
    });

    workstation_links::reconcile(&record).await?;

    let rows = links_of(&record).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session_ids.as_deref(), Some("link-session"));
    assert!(rows[0].recorded_at.is_some());
    assert!(project.t3(MACHINE).revoked_sessions.is_empty(), "a current link stays");

    Ok(())
}

/// An application whose database commits, so a second connection can hold the write lock.
fn committing_app() -> Application {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let file = std::env::temp_dir().join(format!(
        "kitchen-workstation-test-{}-{}.sqlite",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    ));

    app::testing::committing(&format!("sqlite://{}?mode=rwc&busy_timeout=5000", file.display()))
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

/// The test's database file, removed when the test ends, however it ends.
struct OwnDatabase(String);

impl OwnDatabase {
    async fn of_this_test() -> laravel::Result<Self> {
        Ok(Self(
            db::query!("select file from pragma_database_list where name = 'main'")
                .scalar::<String>()
                .await?
                .expect("the test database is a file"),
        ))
    }
}

impl Drop for OwnDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
        }
    }
}

/// A sign-up bob approved and no machine collected yet: its polling secret.
async fn approved_sign_up(app: &Application) -> String {
    let browser = sign_in(app, &bob()).await;
    let started = start_sign_up(app).await;
    approve(app, &browser, started["user_code"].as_str().unwrap(), "auto")
        .await
        .assert_ok();

    started["secret"].as_str().unwrap().to_owned()
}

#[laravel::test(app = committing_app)]
async fn a_poll_that_commits_before_the_cut_off_loses_its_workstation_to_it(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    let secret = approved_sign_up(&app).await;

    let answer = poll(&app, &secret).await.assert_ok().json();
    let key = answer["key"].as_str().expect("a key").to_owned();
    membership::cut_off(&user("bob").await?).await?;

    assert_eq!(Workstation::query().count().await?, 0);
    ws_get(&app, &key, "/api/workstation/boxes").await.assert_unauthorized();

    Ok(())
}

#[laravel::test(app = committing_app)]
async fn a_poll_that_read_its_sign_up_before_the_cut_off_and_writes_after_it_makes_no_key(
    app: Application,
) -> laravel::Result<()> {
    let database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    let secret = approved_sign_up(&app).await;
    let bob = user("bob").await?;

    // The cut-off's first write holds the write lock while the poll runs: the poll reads its
    // approved sign-up, then waits for the lock to delete it.
    let mut cut_off = SqliteConnectOptions::new().filename(&database.0).connect().await?;
    sqlx::query("begin immediate").execute(&mut cut_off).await?;
    let polling = laravel::task::spawn(async move { workstation_sign_ups::poll(&secret).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!polling.is_finished(), "the poll waits for the cut-off's write");
    sqlx::query("delete from workstation_sign_ups where user_id = ?")
        .bind(bob.id as i64)
        .execute(&mut cut_off)
        .await?;
    sqlx::query("commit").execute(&mut cut_off).await?;
    cut_off.close().await?;

    let polled = polling.await.expect("the poll ran")?;
    assert!(matches!(polled, Poll::Gone), "the poll made no key");
    assert_eq!(Workstation::query().count().await?, 0);
    // The rest of the cut-off finds nothing to remove.
    membership::cut_off(&bob).await?;
    assert_eq!(Workstation::query().count().await?, 0);

    Ok(())
}

#[laravel::test(app = committing_app)]
async fn a_poll_after_the_cut_off_finds_no_sign_up(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::of_this_test().await?;
    app.command("migrate --force").await.assert_successful();
    let secret = approved_sign_up(&app).await;

    membership::cut_off(&user("bob").await?).await?;

    let answer = poll(&app, &secret).await;
    assert!(answer.status().is_client_error(), "no key after the cut-off");
    assert!(answer.json()["key"].is_null());
    assert_eq!(Workstation::query().count().await?, 0);

    Ok(())
}
