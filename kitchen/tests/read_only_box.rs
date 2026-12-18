//! A Box whose token cannot push to its repository is told so (#407): the Launch hands it
//! `GH_PUSH=0` and says so in its log. A Box that can push gets no such line.

mod support;

use std::sync::{Arc, Mutex};

use app::models::{Job, JobLine, JobState};
use laravel::process::ProcessFake;
use laravel::testing::prelude::*;
use support::cli::*;

fn launcher_app() -> Application {
    kitchen().with_env("KITCHEN_BOX_TOKEN", "launcher").create()
}

/// What the last `box.sh secrets` read on stdin.
fn secrets_sent(processes: &ProcessFake) -> String {
    processes
        .ran()
        .iter()
        .rev()
        .find(|process| process.command().contains("box.sh secrets"))
        .map(|process| String::from_utf8_lossy(process.input().unwrap_or_default()).into_owned())
        .expect("box.sh secrets ran")
}

async fn launched(app: &Application, person: &Person) -> laravel::Result<(String, String)> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(app, person).await;

    launch(app, &token, "kitchen#7").await.assert_status(202);

    let job = Job::query().order_by(Job::id.desc()).first().await?.expect("a job");
    assert_eq!(job.state, JobState::Done, "{:?}", job.failure);
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;
    let log = lines.into_iter().map(|line| line.text + "\n").collect();

    Ok((secrets_sent(&processes), log))
}

#[laravel::test(app = simulated_app)]
async fn a_box_for_a_repository_its_launcher_can_only_read_is_read_only(app: Application) -> laravel::Result<()> {
    let rita = Person::new("rita")
        .reads("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7");

    let (sent, log) = launched(&app, &rita).await?;

    assert!(sent.lines().any(|line| line == "GH_PUSH=0"), "{sent}");
    assert!(
        log.contains("github: rita can read moyn-dev/kitchen but not push to it: the Box is read-only."),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_can_push_gets_the_secrets_it_got_before(app: Application) -> laravel::Result<()> {
    let wanda = Person::new("wanda")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7");

    let (sent, log) = launched(&app, &wanda).await?;

    assert!(!sent.contains("GH_PUSH"), "{sent}");
    assert!(!log.contains("read-only"), "{log}");

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_launcher_token_box_where_the_app_is_not_installed_is_read_only(app: Application) -> laravel::Result<()> {
    let lena = Person::new("lena")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("uninstalled", "moyn-dev");

    let (sent, log) = launched(&app, &lena).await?;

    assert!(sent.lines().any(|line| line == "GH_PUSH=0"), "{sent}");
    assert!(
        log.contains(
            "github: lena's token can read moyn-dev/kitchen but not push to it, because the Kitchen's GitHub App is \
             not installed for it: the Box is read-only."
        ),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_launcher_token_box_where_the_app_is_installed_can_push(app: Application) -> laravel::Result<()> {
    let lena = Person::new("lena")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("uninstalled", "someone-else");

    let (sent, log) = launched(&app, &lena).await?;

    assert!(!sent.contains("GH_PUSH"), "{sent}");
    assert!(!log.contains("read-only"), "{log}");

    Ok(())
}
