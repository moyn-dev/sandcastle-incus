//! A Box that asked for sibling repositories is its launcher's alone. Its token reaches what its
//! launcher may use in those repositories, and someone who administers the Box's own repository
//! may read none of them. Each test is one door: the launcher gets through, and an administrator
//! of the Box's repository, who gets through to a Box that asked for none, finds nothing.

mod support;

use app::actions::launch::Siblings;
use app::actions::{box_github, jobs};
use app::models::{Archive, BoxRecord, Job, JobKind};
use laravel::model::update;
use laravel::process::{self, ProcessFake};
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

const ALONE: &str = "lena-kitchen-7";
const SHARED: &str = "lena-kitchen-9";
const SESSION: &str = "0b9c-session";

fn lena() -> Person {
    Person::new("lena")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7,moyn-dev/kitchen#9")
}

fn ada() -> Person {
    Person::new("ada")
        .administers("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7,moyn-dev/kitchen#9")
}

/// The Box and its job as a Launch leaves them once the Box's `kitchen-setup.toml` named a
/// sibling repository.
async fn asked_for_a_sibling(record: &BoxRecord, job: &Job) -> laravel::Result<()> {
    jobs::keep_for_launcher(job).await?;
    box_github::note_asked(record, &Siblings::of(&["studio"]).unwrap()).await
}

/// Lena's two Boxes: [`ALONE`], which asked for a sibling, and [`SHARED`], which asked for none.
async fn lenas_boxes() -> laravel::Result<(Job, Job)> {
    let (record, alone) = launched_box("lena", "kitchen", 7).await?;
    asked_for_a_sibling(&record, &alone).await?;
    let (_, shared) = launched_box("lena", "kitchen", 9).await?;

    Ok((alone, shared))
}

fn running() -> ProcessFake {
    let listing = json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": [
        { "name": ALONE, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" },
        { "name": SHARED, "kind": "machine", "state": "running", "privateIP": "10.0.0.6" },
    ] }] });

    process::fake()
        .with("sc ls --json *", listing.to_string())
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=abc\nApp link: t3code://pair?token=abc\n",
        )
        .prevent_stray_processes()
}

fn machines(rows: &Value) -> Vec<String> {
    rows.as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["machine"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn listed(page: &TestResponse, prop: &str) -> Vec<String> {
    machines(page.assert_inertia().prop(prop).expect("a list of Boxes"))
}

#[laravel::test(app = simulated_app)]
async fn the_box_list_names_it_to_its_launcher_alone(app: Application) -> laravel::Result<()> {
    let _processes = running();
    let lena_browser = sign_in(&app, &lena()).await;
    let lena_cli = cli_token_approved_by(&app, &sign_in(&app, &lena()).await).await;
    let ada_browser = sign_in(&app, &ada()).await;
    let ada_cli = cli_token_approved_by(&app, &sign_in(&app, &ada()).await).await;
    lenas_boxes().await?;

    let mine = app.get("/boxes").with_cookies_from(&lena_browser).await;
    assert_eq!(listed(&mine, "boxes"), [SHARED, ALONE], "newest launch first");
    let mine = get(&app, &lena_cli, "/api/cli/boxes?view=mine").await.json();
    assert_eq!(machines(&mine["boxes"]), [SHARED, ALONE]);
    get(&app, &lena_cli, &format!("/api/cli/boxes/{ALONE}"))
        .await
        .assert_ok();

    let others = app.get("/boxes?view=others").with_cookies_from(&ada_browser).await;
    assert_eq!(listed(&others, "boxes"), [SHARED]);
    others.assert_dont_see(ALONE);
    let others = get(&app, &ada_cli, "/api/cli/boxes?view=others").await;
    others.assert_dont_see(ALONE);
    assert_eq!(machines(&others.json()["boxes"]), [SHARED]);
    get(&app, &ada_cli, &format!("/api/cli/boxes/{SHARED}"))
        .await
        .assert_ok();
    get(&app, &ada_cli, &format!("/api/cli/boxes/{ALONE}"))
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn its_jobs_and_their_logs_are_shown_to_its_launcher_alone(app: Application) -> laravel::Result<()> {
    let _processes = running();
    let lena_browser = sign_in(&app, &lena()).await;
    let lena_cli = cli_token_approved_by(&app, &sign_in(&app, &lena()).await).await;
    let ada_browser = sign_in(&app, &ada()).await;
    let ada_cli = cli_token_approved_by(&app, &sign_in(&app, &ada()).await).await;
    let (alone, shared) = lenas_boxes().await?;

    for path in [format!("/jobs/{}", alone.id), format!("/jobs/{}/state", alone.id)] {
        app.get(&path).with_cookies_from(&lena_browser).await.assert_ok();
        app.get(&path).with_cookies_from(&ada_browser).await.assert_not_found();
    }
    app.get(format!("/boxes/{ALONE}/log"))
        .with_cookies_from(&lena_browser)
        .await
        .assert_redirect_to(format!("/jobs/{}", alone.id));
    app.get(format!("/boxes/{ALONE}/log"))
        .with_cookies_from(&ada_browser)
        .await
        .assert_not_found();
    get(&app, &lena_cli, &format!("/api/cli/jobs/{}", alone.id))
        .await
        .assert_ok();
    get(&app, &ada_cli, &format!("/api/cli/jobs/{}", alone.id))
        .await
        .assert_not_found();

    app.get(format!("/jobs/{}", shared.id))
        .with_cookies_from(&ada_browser)
        .await
        .assert_ok();
    app.get("/jobs")
        .with_cookies_from(&ada_browser)
        .await
        .assert_ok()
        .assert_see(SHARED)
        .assert_dont_see(ALONE);
    get(&app, &ada_cli, "/api/cli/jobs")
        .await
        .assert_ok()
        .assert_see(SHARED)
        .assert_dont_see(ALONE);
    app.get("/jobs")
        .with_cookies_from(&lena_browser)
        .await
        .assert_see(ALONE);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_job_started_for_it_later_is_its_launchers_alone_too(app: Application) -> laravel::Result<()> {
    let _processes = running();
    let lena_browser = sign_in(&app, &lena()).await;
    let ada_browser = sign_in(&app, &ada()).await;
    lenas_boxes().await?;

    app.post(format!("/boxes/{ALONE}/stop"))
        .with_cookies_from(&lena_browser)
        .await;
    app.post(format!("/boxes/{SHARED}/stop"))
        .with_cookies_from(&lena_browser)
        .await;

    let newest = |machine: &'static str| async move {
        Job::query()
            .filter(Job::machine.eq(machine))
            .order_by(Job::id.desc())
            .first()
            .await
            .map(|job| job.filter(|job| job.kind == JobKind::Stop).expect("a stop job"))
    };
    let (alone, shared) = (newest(ALONE).await?, newest(SHARED).await?);
    app.get(format!("/jobs/{}", shared.id))
        .with_cookies_from(&ada_browser)
        .await
        .assert_ok();
    app.get(format!("/jobs/{}", alone.id))
        .with_cookies_from(&ada_browser)
        .await
        .assert_not_found();
    app.get(format!("/jobs/{}", alone.id))
        .with_cookies_from(&lena_browser)
        .await
        .assert_ok();

    Ok(())
}

fn pairings_asked(processes: &ProcessFake) -> usize {
    processes
        .ran()
        .iter()
        .filter(|process| process.command().contains("box.sh pair"))
        .count()
}

#[laravel::test(app = simulated_app)]
async fn a_pairing_link_is_made_for_its_launcher_alone(app: Application) -> laravel::Result<()> {
    let processes = running();
    let lena_browser = sign_in(&app, &lena()).await;
    let ada_browser = sign_in(&app, &ada()).await;
    let ada_cli = cli_token_approved_by(&app, &sign_in(&app, &ada()).await).await;
    lenas_boxes().await?;

    app.post(format!("/boxes/{SHARED}/pairing"))
        .with_cookies_from(&ada_browser)
        .await
        .assert_redirect_to(format!("/boxes/{SHARED}/pairing"));
    assert_eq!(
        pairings_asked(&processes),
        1,
        "an administrator pairs with a Box that asked for none"
    );

    app.post(format!("/boxes/{ALONE}/pairing"))
        .with_cookies_from(&ada_browser)
        .await
        .assert_not_found();
    app.get(format!("/boxes/{ALONE}/pairing"))
        .with_cookies_from(&ada_browser)
        .await
        .assert_not_found();
    post(&app, &ada_cli, &format!("/api/cli/boxes/{ALONE}/pairing"), json!({}))
        .await
        .assert_not_found();
    assert_eq!(pairings_asked(&processes), 1, "the Box was asked for no link");

    app.post(format!("/boxes/{ALONE}/pairing"))
        .with_cookies_from(&lena_browser)
        .await
        .assert_redirect_to(format!("/boxes/{ALONE}/pairing"));
    assert_eq!(pairings_asked(&processes), 2);

    Ok(())
}

/// Lena's two deleted Boxes: the archive of the one that asked for a sibling, then the other's.
async fn lenas_archives() -> laravel::Result<(Archive, Archive)> {
    let disk = storage::fake("local")?;
    let mut alone = deleted_archive("lena", "kitchen", 7).await?;
    update!(alone { launcher_alone: true }).await?;
    let shared = deleted_archive("lena", "kitchen", 9).await?;
    for archive in [&alone, &shared] {
        disk.put(&archive.path(), packed_archive(SESSION)).await?;
    }

    Ok((alone, shared))
}

fn archive_paths(prefix: &str, archive: &Archive) -> [String; 3] {
    [
        format!("{prefix}/archives/{}", archive.id),
        format!("{prefix}/archives/{}/sessions/{SESSION}", archive.id),
        format!("{prefix}/archives/{}/download", archive.id),
    ]
}

#[laravel::test(app = simulated_app)]
async fn its_archive_is_read_and_downloaded_by_its_launcher_alone(app: Application) -> laravel::Result<()> {
    let lena_browser = sign_in(&app, &lena()).await;
    let lena_cli = cli_token_approved_by(&app, &sign_in(&app, &lena()).await).await;
    let ada_browser = sign_in(&app, &ada()).await;
    let ada_cli = cli_token_approved_by(&app, &sign_in(&app, &ada()).await).await;
    let (alone, shared) = lenas_archives().await?;

    for path in archive_paths("", &alone) {
        app.get(&path).with_cookies_from(&lena_browser).await.assert_ok();
        app.get(&path).with_cookies_from(&ada_browser).await.assert_not_found();
    }
    for path in archive_paths("/api/cli", &alone) {
        get(&app, &lena_cli, &path).await.assert_ok();
        get(&app, &ada_cli, &path).await.assert_not_found();
    }
    for path in archive_paths("", &shared) {
        app.get(&path).with_cookies_from(&ada_browser).await.assert_ok();
    }
    for path in archive_paths("/api/cli", &shared) {
        get(&app, &ada_cli, &path).await.assert_ok();
    }

    let deleted = app.get("/boxes?view=deleted").with_cookies_from(&ada_browser).await;
    deleted.assert_ok().assert_see(SHARED).assert_dont_see(ALONE);
    get(&app, &ada_cli, "/api/cli/boxes?view=deleted")
        .await
        .assert_ok()
        .assert_see(SHARED)
        .assert_dont_see(ALONE);
    app.get("/")
        .with_cookies_from(&ada_browser)
        .await
        .assert_dont_see(ALONE);
    app.get("/boxes?view=deleted")
        .with_cookies_from(&lena_browser)
        .await
        .assert_see(ALONE);

    Ok(())
}

/// The fact is that the Box ever asked. Its sessions may hold what an earlier token fetched.
#[laravel::test(app = simulated_app)]
async fn a_box_that_asks_for_no_sibling_any_more_stays_its_launchers_alone(app: Application) -> laravel::Result<()> {
    let _processes = running();
    sign_in(&app, &lena()).await;
    let ada_browser = sign_in(&app, &ada()).await;
    lenas_boxes().await?;
    let record = BoxRecord::first_where(BoxRecord::machine.eq(ALONE))
        .await?
        .expect("the Box");

    box_github::note_asked(&record, &Siblings::default()).await?;

    let others = app.get("/boxes?view=others").with_cookies_from(&ada_browser).await;
    assert_eq!(listed(&others, "boxes"), [SHARED]);
    app.get(format!("/boxes/{ALONE}/terminal"))
        .with_cookies_from(&ada_browser)
        .await
        .assert_not_found();

    Ok(())
}
