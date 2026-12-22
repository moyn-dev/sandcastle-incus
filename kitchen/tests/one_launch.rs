//! One Launch per Box (#339): when a job is given up as lost, and what its worker can still do
//! to the Box then.
//!
//! The Launches here that stall run a real process, `tests/fixtures/stand-in-sc.sh`, because a
//! faked process answers at once: it cannot hold a Launch in phase 3, and it cannot die.

use std::future::IntoFuture;
use std::path::PathBuf;
use std::time::Duration;
use std::{env, fs, process as os};

use app::actions::github::{RepositoryAccess, SimulatedPerson};
use app::actions::jobs;
use app::jobs::LaunchBox;
use app::models::{Job, JobState};
use laravel::testing::prelude::*;
use laravel::testing::{TestJobResult, TestResponse};
use laravel::{crypt, process, queue};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const LOST: &str = "The Kitchen lost track of this job.";

fn kitchen(sc: &str) -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", sc),
            ("KITCHEN_LAUNCH_PROJECT", "/sc/acme/boxes"),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

fn faked_app() -> Application {
    kitchen("sc")
}

/// The stand-in `sc`, linked into a directory of its own, which is its Launch Project and its
/// Box. The link, and not a copy: a file this process has just written cannot be run while
/// another of its threads forks.
struct StandIn {
    dir: PathBuf,
}

impl StandIn {
    fn dir() -> PathBuf {
        env::temp_dir().join(format!("kitchen-one-launch-{}", os::id()))
    }

    fn app() -> Application {
        let dir = Self::dir();
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a directory for the stand-in sc");
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stand-in-sc.sh");
        std::os::unix::fs::symlink(script, dir.join("sc")).expect("a link to the stand-in sc");
        fs::write(
            dir.join("box-output"),
            "== 4. box\nThread path: /threads/abc\n== 5. pairing\n\
             Pairing URL: http://0.0.0.0:3773/pair#token=ghu_PairingToken1234567890\n\
             App link: t3code://pair?token=ghu_PairingToken1234567890\n",
        )
        .expect("the Box's output");

        kitchen(dir.join("sc").to_str().expect("a path in UTF-8"))
    }

    fn of_this_test() -> Self {
        Self { dir: Self::dir() }
    }

    /// The first Launch that reaches phase 3 stays there, with its secrets read and not written,
    /// until [`StandIn::release`].
    fn stall_the_first_launch(&self) {
        fs::write(self.dir.join("stall"), "").expect("the stall");
    }

    /// Waits for the Launch to stall, and answers the process it stalls in.
    async fn stalled(&self) -> u32 {
        let pid = self.dir.join("stalled/pid");
        eventually("the Launch stalls in phase 3", || pid.exists()).await;

        fs::read_to_string(pid).expect("the pid").trim().parse().expect("a pid")
    }

    fn release(&self) {
        fs::write(self.dir.join("release"), "").expect("the release");
    }

    /// Whether the stalled process went on after [`StandIn::release`], to write its secret.
    fn resumed(&self) -> bool {
        self.dir.join("stalled/resumed").exists()
    }

    /// The renewal secret in the Box's file: the one the last `box.sh secrets` to end wrote.
    fn box_secret(&self) -> String {
        fs::read_to_string(self.dir.join("box-secret")).expect("the Box's secret file")
    }
}

async fn eventually(what: &str, mut holds: impl FnMut() -> bool) {
    for _ in 0..3000 {
        if holds() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("waited 30 seconds: {what}");
}

/// Whether the process can still do anything. A killed process that nobody has waited for yet is
/// still listed, with the state `Z`.
fn alive(pid: u32) -> bool {
    let listed = os::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let state = String::from_utf8_lossy(&listed.stdout);

    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

async fn launch_as_bob(app: &Application) -> TestResponse {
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
        .await
}

/// One attempt of the job, as the queue worker runs it.
fn attempt(
    app: &Application,
    job: &Job,
) -> laravel::Result<impl Future<Output = TestJobResult> + Send + 'static + use<>> {
    let token = crypt::encrypt(
        SimulatedPerson {
            login: "bob".to_owned(),
            member: true,
            repositories: [("moyn-dev/kitchen".parse()?, RepositoryAccess::Read)].into(),
            ..SimulatedPerson::default()
        }
        .token()?,
    )?;

    Ok(app
        .job(LaunchBox {
            job: job.clone(),
            token,
            thread: None,
            link_to_hub: None,
            update_t3: None,
        })
        .into_future())
}

async fn the_newest_job() -> laravel::Result<Job> {
    Ok(Job::query().order_by(Job::id.desc()).first().await?.expect("a job"))
}

async fn renew_with(app: &Application, secret: &str) -> TestResponse {
    app.post("/api/github-token").form([("secret", secret)]).await
}

#[laravel::test(app = faked_app)]
async fn a_job_that_waited_in_the_queue_is_not_lost_before_its_own_run_time_passes(
    app: Application,
) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let _queue = queue::fake();
    launch_as_bob(&app).await;
    let waited = the_newest_job().await?;

    // The worker was busy for an hour, then took the job.
    app.travel(60.minutes());
    jobs::begin(&waited).await?;

    // 80 minutes after the job was created, 20 after it began.
    app.travel(20.minutes());
    launch_as_bob(&app)
        .await
        .assert_redirect_to(format!("/jobs/{}", waited.id));
    assert_eq!(Job::find_or_fail(waited.id).await?.state, JobState::Running);

    app.travel(84.minutes());
    launch_as_bob(&app)
        .await
        .assert_redirect_to(format!("/jobs/{}", waited.id));

    // 106 minutes after it began, no attempt of it runs any more.
    app.travel(2.minutes());
    launch_as_bob(&app)
        .await
        .assert_redirect_to(format!("/jobs/{}", waited.id + 1));
    let lost = Job::find_or_fail(waited.id).await?;
    assert_eq!(lost.state, JobState::Failed);
    assert!(lost.failure.is_some_and(|failure| failure.starts_with(LOST)));

    Ok(())
}

#[laravel::test(app = faked_app)]
async fn a_job_is_not_lost_while_its_second_attempt_runs_however_late_that_began(
    app: Application,
) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let _queue = queue::fake();
    launch_as_bob(&app).await;
    let job = the_newest_job().await?;
    jobs::begin(&job).await?;

    // The first attempt ended with its worker, and the queue delivered the job again 100 minutes
    // later, behind other jobs.
    app.travel(100.minutes());
    jobs::begin(&job).await?;

    // 120 minutes after the job began, 20 into its second attempt.
    app.travel(20.minutes());
    launch_as_bob(&app)
        .await
        .assert_redirect_to(format!("/jobs/{}", job.id));
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Running);

    app.travel(86.minutes());
    launch_as_bob(&app)
        .await
        .assert_redirect_to(format!("/jobs/{}", job.id + 1));
    assert_eq!(Job::find_or_fail(job.id).await?.state, JobState::Failed);

    Ok(())
}

#[laravel::test(app = faked_app)]
async fn a_job_that_was_given_up_as_lost_is_not_begun(app: Application) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let _queue = queue::fake();
    launch_as_bob(&app).await;
    let lost = the_newest_job().await?;
    app.travel(106.minutes());
    launch_as_bob(&app).await;

    // The worker holds the job as the queue delivered it, queued, and asks to begin it.
    assert!(jobs::begin(&lost).await?.is_none());
    let lost = Job::find_or_fail(lost.id).await?;
    assert_eq!(lost.state, JobState::Failed);
    assert_eq!(lost.started_at, None);

    Ok(())
}

/// The issue's case. The first Launch waited in the queue and stalls in phase 3, holding its
/// secret. Two more Launches are asked for while it is stalled: one alone sends the pending
/// secret again, and it takes the second to end that secret. Each runs if the Kitchen starts it.
/// Then the first Launch goes on and the Box writes what it was sent.
#[laravel::test(app = StandIn::app)]
async fn launches_asked_for_while_one_is_stalled_in_phase_3_leave_the_box_a_secret_that_renews(
    app: Application,
) -> laravel::Result<()> {
    let sc = StandIn::of_this_test();
    let _queue = queue::fake();
    sc.stall_the_first_launch();
    launch_as_bob(&app).await;
    let first = the_newest_job().await?;

    app.travel(50.minutes());
    let stalled = tokio::spawn(attempt(&app, &first)?);
    sc.stalled().await;

    // 76 minutes after the first Launch was created, 26 into its run.
    app.travel(26.minutes());
    for _ in 0..2 {
        launch_as_bob(&app).await;
        if let Some(beside) = Job::first_where(Job::state.eq(JobState::Queued)).await? {
            attempt(&app, &beside)?.await.assert_succeeded();
        }
    }

    sc.release();
    stalled.await.expect("the first Launch").assert_succeeded();

    renew_with(&app, &sc.box_secret())
        .await
        .assert_ok()
        .assert_see("access_token=ghs_");
    // No Launch started beside the stalled one, and it ended as itself.
    app.assert_database_count("box_jobs", 1).await;
    let first = Job::find_or_fail(first.id).await?;
    assert_eq!((first.state, first.failure), (JobState::Done, None));

    // The Box is free now, and the next Launch replaces the secret.
    let before = sc.box_secret();
    launch_as_bob(&app).await;
    attempt(&app, &the_newest_job().await?)?.await.assert_succeeded();
    assert_ne!(sc.box_secret(), before);
    renew_with(&app, &sc.box_secret()).await.assert_ok();
    renew_with(&app, &before).await.assert_forbidden();

    Ok(())
}

/// What ends a stalled Launch: the queue drops an attempt at the job's timeout
/// (`tokio::time::timeout` in laravel-rust-queue's `Run::attempt`), and the `sc` it waits for is
/// killed with it. The job stays unfinished until the queue delivers it again or it is given up
/// as lost, and by then nothing of it can write to the Box.
#[laravel::test(app = StandIn::app)]
async fn a_stalled_launch_dies_with_its_attempt_and_the_launch_after_it_leaves_a_secret_that_renews(
    app: Application,
) -> laravel::Result<()> {
    let sc = StandIn::of_this_test();
    let _queue = queue::fake();
    sc.stall_the_first_launch();
    launch_as_bob(&app).await;
    let first = the_newest_job().await?;
    let stalled = tokio::spawn(attempt(&app, &first)?);
    let pid = sc.stalled().await;
    assert!(alive(pid));

    stalled.abort();
    assert!(stalled.await.is_err_and(|ended| ended.is_cancelled()));
    eventually("the stalled sc is killed", || !alive(pid)).await;

    app.travel(104.minutes());
    launch_as_bob(&app)
        .await
        .assert_redirect_to(format!("/jobs/{}", first.id));
    app.travel(2.minutes());
    launch_as_bob(&app)
        .await
        .assert_redirect_to(format!("/jobs/{}", first.id + 1));
    attempt(&app, &the_newest_job().await?)?.await.assert_succeeded();
    assert_eq!(the_newest_job().await?.state, JobState::Done);
    let second = sc.box_secret();

    sc.release();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!sc.resumed(), "the stalled Launch wrote to the Box after it was ended");
    assert_eq!(sc.box_secret(), second);
    renew_with(&app, &second)
        .await
        .assert_ok()
        .assert_see("access_token=ghs_");

    Ok(())
}
