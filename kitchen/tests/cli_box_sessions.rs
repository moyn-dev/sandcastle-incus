//! `GET /api/cli/boxes/{box}/sessions` and `GET /api/cli/boxes/{box}/sessions/{session}`: what
//! `sc box session list` and `sc box session show` read. The Box is the `sc` fake: a listing of
//! one session, and a read that answers from the offset it was asked for.

mod support;

use std::sync::{Arc, Mutex};

use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const SESSION: &str = "5f0c1d2e-aaaa-bbbb-cccc-0123456789ab";
const BOX: &str = "lena-kitchen-7";

fn record() -> String {
    format!(
        "{}\n",
        json!({ "type": "user", "timestamp": "2026-12-04T10:00:00.000Z", "message": { "content": "hello from the Box" } })
    )
}

/// The Box of [`BOX`], listed as running when `running`, with one session.
fn the_box(running: bool) -> (Machines, ProcessFake) {
    let machines: Machines = Default::default();
    if running {
        machines.lock().unwrap().push(BOX.to_owned());
    }
    let project = launch_project(&machines)
        .with(
            "sc connect -q * -- *sort -k3,3nr*",
            format!("claude 120 1765000000 -home-dev-kitchen/{SESSION}.jsonl\n"),
        )
        .with("sc connect -q * -- *stat -c*", |invocation: &Invocation| {
            if !invocation.command().contains(SESSION) {
                return process::result().output("none\n");
            }
            let from = invocation
                .command()
                .split_once("from=")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .unwrap_or_default()
                .to_owned();
            let record = record();
            match from.as_str() {
                "-1" => process::result().output(format!("{} 0\n{record}", record.len())),
                from => {
                    let at: usize = from.parse().unwrap();
                    process::result().output(format!("{} {at}\n\n{record}", at + record.len()))
                }
            }
        });

    (machines, project)
}

fn box_reads(processes: &ProcessFake) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().starts_with("sc connect"))
        .count()
}

async fn lenas_box(app: &Application) -> laravel::Result<String> {
    let lena = cli_token(app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    launched_box("lena", "kitchen", 7).await?;

    Ok(lena)
}

fn sessions_path() -> String {
    format!("/api/cli/boxes/{BOX}/sessions")
}

fn session_path(from: Option<u64>) -> String {
    match from {
        Some(from) => format!("/api/cli/boxes/{BOX}/sessions/{SESSION}?from={from}"),
        None => format!("/api/cli/boxes/{BOX}/sessions/{SESSION}"),
    }
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_lists_the_sessions_of_their_running_box_without_github(app: Application) -> laravel::Result<()> {
    let (_machines, project) = the_box(true);
    let _processes = project.prevent_stray_processes();
    let lena = lenas_box(&app).await?;
    drop_grant(&lena).await?;

    get(&app, &lena, &sessions_path())
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "machine": BOX,
            "state": "running",
            "sessions": [{
                "agent": "claude",
                "id": SESSION,
                "path": format!("-home-dev-kitchen/{SESSION}.jsonl"),
                "bytes": 120,
                "modified": 1765000000,
                "parent": null,
                "subagent": false,
            }],
            "limit": 200,
            "error": null,
        }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_reader_lists_them_and_a_stranger_gets_a_404_and_no_box_is_asked(app: Application) -> laravel::Result<()> {
    let (_machines, project) = the_box(true);
    let processes = project.prevent_stray_processes();
    lenas_box(&app).await?;
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;

    let listed = get(&app, &rita, &sessions_path()).await.assert_ok().json();
    assert_eq!(listed["sessions"][0]["id"], SESSION);
    let read = box_reads(&processes);

    get(&app, &sam, &sessions_path()).await.assert_not_found();
    get(&app, &sam, &session_path(None)).await.assert_not_found();
    assert_eq!(box_reads(&processes), read, "a stranger reaches no Box");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_reader_whose_grant_is_gone_is_asked_to_renew_it(app: Application) -> laravel::Result<()> {
    let (_machines, project) = the_box(true);
    let _processes = project.prevent_stray_processes();
    lenas_box(&app).await?;
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    drop_grant(&rita).await?;

    for path in [sessions_path(), session_path(None)] {
        get(&app, &rita, &path)
            .await
            .assert_status(428)
            .assert_exact_json(json!({ "error": "github_token_needed" }));
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn githubs_yes_holds_for_a_minute_per_cli_token(app: Application) -> laravel::Result<()> {
    let (_machines, project) = the_box(true);
    let _processes = project.prevent_stray_processes();
    lenas_box(&app).await?;
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    let other = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    drop_grant(&other).await?;

    get(&app, &rita, &session_path(None)).await.assert_ok();
    drop_grant(&rita).await?;
    get(&app, &rita, &session_path(Some(10))).await.assert_ok();
    get(&app, &other, &session_path(Some(10))).await.assert_status(428);

    app.travel(61.seconds());
    get(&app, &rita, &session_path(Some(10))).await.assert_status(428);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_unknown_box_and_an_unknown_or_malformed_session_are_a_404(app: Application) -> laravel::Result<()> {
    let (_machines, project) = the_box(true);
    let _processes = project.prevent_stray_processes();
    let lena = lenas_box(&app).await?;

    for path in [
        "/api/cli/boxes/nobody-nothing-1/sessions".to_owned(),
        format!("/api/cli/boxes/nobody-nothing-1/sessions/{SESSION}"),
        format!("/api/cli/boxes/{BOX}/sessions/nothing-here"),
        format!("/api/cli/boxes/{BOX}/sessions/not.a.session"),
    ] {
        get(&app, &lena, &path)
            .await
            .assert_not_found()
            .assert_exact_json(json!({ "error": "There is no such thing, or you may not see it." }));
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_session_is_read_from_its_end_or_from_the_offset_sc_names(app: Application) -> laravel::Result<()> {
    let (_machines, project) = the_box(true);
    let processes = project.prevent_stray_processes();
    let lena = lenas_box(&app).await?;
    let size = record().len() as u64;

    let end = get(&app, &lena, &session_path(None)).await.assert_ok().json();
    assert_eq!(end["machine"], BOX);
    assert_eq!(end["state"], "running");
    assert_eq!(end["session"], SESSION);
    assert_eq!(end["error"], Value::Null);
    assert_eq!(end["chunk"]["from"], 0);
    assert_eq!(end["chunk"]["to"], size);
    assert_eq!(end["chunk"]["entries"][0]["kind"], "prompt");
    assert_eq!(end["chunk"]["entries"][0]["text"], "hello from the Box");
    processes.assert_ran_where(|process| process.command().contains("from=-1"));

    let next = get(&app, &lena, &session_path(Some(42))).await.assert_ok().json();
    processes.assert_ran_where(|process| process.command().contains("from=42"));
    assert_eq!(next["chunk"]["from"], 42);
    assert_eq!(next["chunk"]["to"], 42 + size);
    assert_eq!(next["chunk"]["entries"].as_array().map(Vec::len), Some(1));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_is_not_running_is_said_and_not_asked(app: Application) -> laravel::Result<()> {
    let (_machines, project) = the_box(false);
    let processes = project.prevent_stray_processes();
    let lena = lenas_box(&app).await?;

    get(&app, &lena, &sessions_path())
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "machine": BOX,
            "state": "absent",
            "sessions": [],
            "limit": 200,
            "error": null,
        }));
    get(&app, &lena, &session_path(None))
        .await
        .assert_ok()
        .assert_exact_json(json!({
            "machine": BOX,
            "state": "absent",
            "agent": "claude",
            "session": SESSION,
            "chunk": null,
            "error": null,
        }));
    assert_eq!(box_reads(&processes), 0, "no Box is asked, so none is started");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_does_not_answer_is_said(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(vec![BOX.to_owned()]));
    let _processes = launch_project(&machines)
        .with("sc connect -q * -- *claude/projects*", process::result().exit_code(1))
        .prevent_stray_processes();
    let lena = lenas_box(&app).await?;

    let listed = get(&app, &lena, &sessions_path()).await.assert_ok().json();
    assert_eq!(listed["error"], "The Box did not list its sessions.");
    let read = get(&app, &lena, &session_path(None)).await.assert_ok().json();
    assert_eq!(read["error"], "The Box did not answer.");
    assert_eq!(read["chunk"], Value::Null);

    Ok(())
}

/// #296: `sc box session show` gets what the page gets, so a value the Kitchen holds for the Box's
/// repository is not in it, whatever its shape.
#[laravel::test(app = simulated_app)]
async fn a_value_the_kitchen_holds_is_not_shown_whatever_its_shape(app: Application) -> laravel::Result<()> {
    let (_machines, project) = the_box(true);
    let _processes = project.prevent_stray_processes();
    let lena = lenas_box(&app).await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("GREETING")?,
        "from the Box",
        &user("lena").await?,
    )
    .await?;

    get(&app, &lena, &session_path(None))
        .await
        .assert_ok()
        .assert_dont_see("from the Box")
        .assert_json_path("chunk.entries.0.text", "hello [secret]");

    Ok(())
}

/// The same through `sc`: GitHub's yes of a moment ago does not open a Box that has since asked
/// for a sibling repository.
#[laravel::test(app = simulated_app)]
async fn a_box_that_asked_for_siblings_shows_its_sessions_to_its_launcher_alone(
    app: Application,
) -> laravel::Result<()> {
    let (_machines, project) = the_box(true);
    let processes = project.prevent_stray_processes();
    let lena = cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let rita = cli_token(&app, &Person::new("rita").reads("moyn-dev/kitchen")).await;
    get(&app, &rita, &session_path(None)).await.assert_ok();
    let read = box_reads(&processes);

    let siblings = app::actions::launch::Siblings::of(&["studio"]).unwrap();
    app::actions::box_github::note_asked(&record, &siblings).await?;

    get(&app, &rita, &sessions_path()).await.assert_not_found();
    get(&app, &rita, &session_path(None)).await.assert_not_found();
    assert_eq!(box_reads(&processes), read, "the Box was not asked for anyone else");
    get(&app, &lena, &session_path(None)).await.assert_ok();

    Ok(())
}
