//! A Box whose token cannot push to its repository is told so (#407): the Launch hands it
//! `GH_PUSH=0` and says so in its log. A Box that can push gets no such line. A read-only Box
//! also gets its outlet (#458): `GH_FORK` in launcher mode when the launcher has a fork the App
//! is installed for, `GH_FORK_FIRST` when the App is there and the fork is not, else nothing.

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

fn outlet_lines(sent: &str) -> Vec<&str> {
    sent.lines()
        .filter(|line| line.starts_with("GH_FORK") || line.starts_with("GH_PUSH"))
        .collect()
}

#[laravel::test(app = launcher_app)]
async fn a_launcher_token_reader_with_a_fork_where_the_app_is_installed_pushes_to_the_fork(
    app: Application,
) -> laravel::Result<()> {
    let lena = Person::new("lena")
        .reads("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("forked", "lena/kitchen=moyn-dev/kitchen");

    let (sent, log) = launched(&app, &lena).await?;

    assert_eq!(outlet_lines(&sent), ["GH_PUSH=0", "GH_FORK=lena/kitchen"], "{sent}");
    assert!(
        log.contains(
            "github: lena can read moyn-dev/kitchen but not push to it: the Box is read-only. Its agent is told to \
             push a change to the fork lena/kitchen and to give the person the link that opens the pull request."
        ),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_fork_where_the_app_is_not_installed_is_no_outlet(app: Application) -> laravel::Result<()> {
    let lena = Person::new("lena")
        .reads("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("forked", "lena/kitchen=moyn-dev/kitchen")
        .with("uninstalled", "lena");

    let (sent, log) = launched(&app, &lena).await?;

    assert_eq!(outlet_lines(&sent), ["GH_PUSH=0"], "{sent}");
    assert!(
        log.contains("the Box is read-only. Its agent is told to hand over a change as a patch."),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_launcher_without_a_fork_where_the_app_is_installed_is_asked_to_fork_first(
    app: Application,
) -> laravel::Result<()> {
    let lena = Person::new("lena")
        .reads("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7");

    let (sent, log) = launched(&app, &lena).await?;

    assert_eq!(outlet_lines(&sent), ["GH_PUSH=0", "GH_FORK_FIRST=1"], "{sent}");
    assert!(
        log.contains(
            "the Box is read-only. lena has no fork of moyn-dev/kitchen: its agent is told to ask the person to fork \
             it on GitHub and to hand over a patch until a Launch finds the fork."
        ),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_repository_of_the_same_name_that_is_no_fork_of_the_upstream_is_no_outlet(
    app: Application,
) -> laravel::Result<()> {
    for lena in [
        Person::new("lena")
            .reads("moyn-dev/kitchen,lena/kitchen")
            .issues("moyn-dev/kitchen#7"),
        Person::new("lena")
            .reads("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("forked", "lena/kitchen=someone-else/kitchen"),
    ] {
        let (sent, log) = launched(&app, &lena).await?;

        assert_eq!(outlet_lines(&sent), ["GH_PUSH=0"], "{sent}");
        assert!(
            log.contains("Its agent is told to hand over a change as a patch."),
            "{log}"
        );
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_app_token_reader_hands_over_a_patch_even_with_a_fork(app: Application) -> laravel::Result<()> {
    let rita = Person::new("rita")
        .reads("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("forked", "rita/kitchen=moyn-dev/kitchen");

    let (sent, log) = launched(&app, &rita).await?;

    assert_eq!(outlet_lines(&sent), ["GH_PUSH=0"], "{sent}");
    assert!(
        log.contains("Its agent is told to hand over a change as a patch."),
        "{log}"
    );

    Ok(())
}

/// The `GH_APP_INSTALL_URL` line, when the Launch sent one (#407).
fn install_line(sent: &str) -> Option<&str> {
    sent.lines().find(|line| line.starts_with("GH_APP_INSTALL_URL="))
}

const INSTALL_LINE: &str = "GH_APP_INSTALL_URL=https://github.com/apps/kitchen-simulated/installations/new";

/// Installing the App would let the Box push: on the repository's owner where the launcher may
/// write, or on the launcher's own account where the outlet is a patch for want of it.
#[laravel::test(app = launcher_app)]
async fn a_launcher_token_box_that_installing_the_app_would_let_push_gets_the_install_link(
    app: Application,
) -> laravel::Result<()> {
    for lena in [
        // The App is not installed for the repository.
        Person::new("lena")
            .writes("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("uninstalled", "moyn-dev"),
        // A fork the App is not installed for.
        Person::new("lena")
            .reads("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("forked", "lena/kitchen=moyn-dev/kitchen")
            .with("uninstalled", "lena"),
        // No fork, and the App is not on the launcher's account.
        Person::new("lena")
            .reads("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("uninstalled", "lena"),
    ] {
        let (sent, _) = launched(&app, &lena).await?;

        assert_eq!(install_line(&sent), Some(INSTALL_LINE), "{sent}");
    }

    Ok(())
}

/// Every other Box gets what it got before #407 slice 3.
#[laravel::test(app = launcher_app)]
async fn a_box_that_installing_the_app_would_not_help_gets_no_install_link(app: Application) -> laravel::Result<()> {
    for lena in [
        // A fork the App covers.
        Person::new("lena")
            .reads("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("forked", "lena/kitchen=moyn-dev/kitchen"),
        // A fork to make first.
        Person::new("lena")
            .reads("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7"),
        // A repository of the same name that is no fork.
        Person::new("lena")
            .reads("moyn-dev/kitchen,lena/kitchen")
            .issues("moyn-dev/kitchen#7")
            .with("uninstalled", "lena"),
        // A Box that can push.
        Person::new("lena")
            .writes("moyn-dev/kitchen")
            .issues("moyn-dev/kitchen#7"),
    ] {
        let (sent, _) = launched(&app, &lena).await?;

        assert_eq!(install_line(&sent), None, "{sent}");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_app_token_reader_gets_no_install_link(app: Application) -> laravel::Result<()> {
    let rita = Person::new("rita")
        .reads("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7");

    let (sent, _) = launched(&app, &rita).await?;

    assert_eq!(install_line(&sent), None, "{sent}");

    Ok(())
}

#[laravel::test(app = launcher_app)]
async fn a_launcher_token_box_that_can_push_gets_no_outlet(app: Application) -> laravel::Result<()> {
    let lena = Person::new("lena")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
        .with("forked", "lena/kitchen=moyn-dev/kitchen");

    let (sent, log) = launched(&app, &lena).await?;

    assert!(outlet_lines(&sent).is_empty(), "{sent}");
    assert!(!log.contains("read-only"), "{log}");

    Ok(())
}
