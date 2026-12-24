//! Repository images (#395): when the Kitchen bakes, and when Cleanup removes them.

mod support;

use std::sync::{Arc, Mutex};

use app::actions::cleanup;
use app::actions::launch::{LaunchTarget, box_name};
use app::actions::repository_image::{self, RepositoryImage};
use app::jobs::{BakeRepositoryImage, LaunchBox};
use app::models::{BoxRecord, CleanupRun, Job, JobKind, JobLine, JobState, RepositorySecret, User};
use laravel::auth::social::Token;
use laravel::crypt;
use laravel::http::client;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::queue;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use support::github_app::*;

const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const ALIAS: &str = "kitchen-repo-moyn-dev-kitchen";
const BUILD: &str = "kitchen-repo-moyn-dev-kitchen-20261215-101500";
const PAIRING_TOKEN: &str = "ghu_PairingToken1234567890";
const KITCHEN_SETUP: &str = "[tools]\n";

fn kitchen() -> laravel::foundation::ApplicationBuilder {
    app::testing::configure().with_envs([
        ("APP_URL", "https://kitchen.example.dev"),
        ("KITCHEN_GITHUB_ORG", "moyn-dev"),
        ("KITCHEN_SC_BIN", "sc"),
        ("KITCHEN_LAUNCH_PROJECT", PROJECT),
        ("GITHUB_CLIENT_ID", "Iv23-kitchen"),
        ("GITHUB_CLIENT_SECRET", "kitchen-secret"),
        ("KITCHEN_REPOSITORY_IMAGES", "true"),
    ])
}

fn live_app() -> Application {
    kitchen().create()
}

fn acting_app() -> Application {
    kitchen().with_env("KITCHEN_CLEANUP", "act").create()
}

/// The image a bake of `moyn-dev/kitchen` recorded, with no secret, from the Box image
/// `feedface`, of a default branch with no `kitchen-setup.toml` and no `mise.toml`.
fn current() -> RepositoryImage {
    RepositoryImage {
        alias: ALIAS.to_owned(),
        repository: REPOSITORY_ID,
        build: BUILD.to_owned(),
        base: "feedface".to_owned(),
        setup: repository_image::setup_hash(None, None),
        secrets: repository_image::secrets_hash([]),
        siblings: Vec::new(),
        tools: None,
    }
}

/// `sc image alias list --json` of `(name, fingerprint, description)`.
fn listed(aliases: &[(&str, &str, &str)]) -> String {
    aliases
        .iter()
        .map(|(name, fingerprint, description)| {
            json!({ "name": name, "fingerprint": fingerprint, "description": description })
        })
        .collect::<Value>()
        .to_string()
}

fn aliases(image: Option<&RepositoryImage>) -> String {
    let description = image.map(RepositoryImage::description);
    let mut aliases = vec![("kitchen-box-latest", "feedface", "")];
    if let Some(description) = &description {
        aliases.push((BUILD, "beefcafe", ""));
        aliases.push((ALIAS, "beefcafe", description));
    }

    listed(&aliases)
}

type Machines = Arc<Mutex<Vec<&'static str>>>;

fn sc(aliases: String) -> ProcessFake {
    let machines = Machines::default();
    let listed = machines.clone();
    let created = machines.clone();

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let entries: Vec<Value> = listed
                .lock()
                .unwrap()
                .iter()
                .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
                .collect();
            process::result().output(json!({ "listings": [{ "path": PROJECT, "entries": entries }] }).to_string())
        })
        .with("sc image alias list *", process::result().output(aliases))
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push(BOX);
            process::result().output("Machine created.\n")
        })
        .with(format!("sc connect -q {PROJECT}/{BOX} -- true").as_str(), "")
        .with("sc connect -q * tar -x -C *", "")
        .with(
            "sc connect -q *box.sh secrets*",
            format!(
                "== 4. box\nThread path: /threads/abc\n== 5. pairing\n\
                 Pairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\nApp link: t3code://pair?token={PAIRING_TOKEN}\n"
            ),
        )
        .prevent_stray_processes()
}

/// GitHub for a launcher with `answer`, on a repository whose default branch has
/// `kitchen-setup.toml` when given.
fn github(answer: Value, kitchen_setup: Option<&str>) -> client::HttpFake {
    let file = match kitchen_setup {
        Some(text) => client::response().body(text.to_owned()),
        None => client::response().status(404),
    };

    client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", answer)
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml",
            file,
        )
        .with("api.github.com/repos/moyn-dev/kitchen/contents/mise.toml", 404)
        .prevent_stray_requests()
}

async fn launch(app: &Application) -> laravel::Result<Job> {
    installed(granted()).await?;
    let user = User::factory().create().await?;
    let target = LaunchTarget::issue("moyn-dev/kitchen".parse()?, 7);
    let name = box_name("bob", &target)?;
    create!(BoxRecord {
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
    })
    .await?;
    let job = create!(Job {
        kind: JobKind::Launch,
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await?;
    let token = crypt::encrypt(Token {
        access: "ghu_LauncherToken1234567890".to_owned(),
        refresh: None,
        expires_at: Some(Timestamp::from_second(4_000_000_000)?),
        scopes: Vec::new(),
    })?;

    app.job(LaunchBox {
        job: job.clone(),
        token,
        thread: None,
        link_to_hub: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    let job = Job::find_or_fail(job.id).await?;
    assert_eq!(job.state, JobState::Done, "{:?} {}", job.failure, stored_log().await?);

    Ok(job)
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

async fn bakes() -> laravel::Result<Vec<Job>> {
    Job::query().filter(Job::kind.eq(JobKind::Bake)).get().await
}

#[laravel::test(app = live_app)]
async fn a_writers_launch_of_a_repository_without_an_image_queues_a_bake(app: Application) -> laravel::Result<()> {
    let _http = github(a_writer(), None);
    let jobs = queue::fake();
    let _sc = sc(aliases(None));

    launch(&app).await?;

    jobs.assert_pushed_times::<BakeRepositoryImage>(1);
    // On its own queue, which its own worker takes: a Launch never waits behind a bake.
    jobs.assert_pushed_where::<BakeRepositoryImage>(|pushed| pushed.queue() == "bakes");
    jobs.assert_not_pushed_where::<LaunchBox>(|pushed| pushed.queue() == "bakes");
    let bakes = bakes().await?;
    assert_eq!(bakes.len(), 1);
    assert_eq!(
        bakes[0].machine,
        repository_image::bake_machine(&"moyn-dev/kitchen".parse()?).as_str()
    );
    assert_eq!(
        (bakes[0].owner.as_str(), bakes[0].repo.as_str()),
        ("moyn-dev", "kitchen")
    );
    let log = stored_log().await?;
    assert!(
        log.contains(&format!(
            "Repository image {ALIAS}: there is none, so the Kitchen bakes it again (job {})",
            bakes[0].id
        )),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_writers_launch_with_an_up_to_date_image_queues_no_bake(app: Application) -> laravel::Result<()> {
    let _http = github(a_writer(), None);
    let jobs = queue::fake();
    let _sc = sc(aliases(Some(&current())));

    launch(&app).await?;

    jobs.assert_not_pushed::<BakeRepositoryImage>();
    assert!(
        stored_log()
            .await?
            .contains(&format!("Repository image {ALIAS}: up to date"))
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_readers_launch_queues_no_bake(app: Application) -> laravel::Result<()> {
    let _http = github(a_reader(), None);
    let jobs = queue::fake();
    let processes = sc(aliases(None));

    launch(&app).await?;

    jobs.assert_not_pushed::<BakeRepositoryImage>();
    processes.assert_not_ran("sc image alias *");

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_new_box_image_makes_the_repository_image_stale(app: Application) -> laravel::Result<()> {
    let _http = github(a_writer(), None);
    let jobs = queue::fake();
    let moved = RepositoryImage {
        base: "0123abcd".to_owned(),
        ..current()
    };
    let _sc = sc(aliases(Some(&moved)));

    launch(&app).await?;

    jobs.assert_pushed_times::<BakeRepositoryImage>(1);
    assert!(stored_log().await?.contains("the Box image moved since its bake"));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_changed_repository_secret_makes_the_repository_image_stale(app: Application) -> laravel::Result<()> {
    let _http = github(
        a_writer(),
        Some("[secrets.API_KEY]\ndescription = \"x\"\nrequired = true\n"),
    );
    let jobs = queue::fake();
    let _sc = sc(aliases(Some(&current())));
    let admin = User::factory().create().await?;
    create!(RepositorySecret {
        repository_id: Some(REPOSITORY_ID),
        owner: "moyn-dev",
        repo: "kitchen",
        name: "API_KEY",
        value: "a-new-value-12345678",
        set_by: admin.id,
        set_at: laravel::now(),
    })
    .await?;

    launch(&app).await?;

    jobs.assert_pushed_times::<BakeRepositoryImage>(1);
    assert!(
        stored_log()
            .await?
            .contains("a Repository secret changed since its bake")
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_changed_setup_on_the_default_branch_makes_the_repository_image_stale(
    app: Application,
) -> laravel::Result<()> {
    let http = github(a_writer(), Some(KITCHEN_SETUP));
    let jobs = queue::fake();
    let _sc = sc(aliases(Some(&current())));

    launch(&app).await?;

    jobs.assert_pushed_times::<BakeRepositoryImage>(1);
    assert!(
        stored_log()
            .await?
            .contains("kitchen-setup.toml or mise.toml changed on the default branch since its bake")
    );
    // The default branch's files, read with the launcher's token.
    http.assert_sent(|request| {
        request.url().ends_with("/contents/mise.toml")
            && request.has_header("authorization", "Bearer ghu_LauncherToken1234567890")
    });

    Ok(())
}

/// A bake reads the default branch's `kitchen-setup.toml`. A Launch on a branch whose file asks
/// for other secrets hands another set than the bake did, and that is no reason to bake again:
/// after every such Launch the next would find the image stale once more.
#[laravel::test(app = live_app)]
async fn a_launch_on_a_branch_that_asks_for_other_secrets_finds_the_image_up_to_date(
    app: Application,
) -> laravel::Result<()> {
    let http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with(
            "api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7",
            json!({ "ref": "refs/heads/issues/7" }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml*",
            |request: &client::Request| {
                if request.url().contains("ref=issues") {
                    client::response().body("[secrets.API_KEY]\ndescription = \"x\"\nrequired = true\n")
                } else {
                    client::response().status(404)
                }
            },
        )
        .with("api.github.com/repos/moyn-dev/kitchen/contents/mise.toml*", 404)
        .prevent_stray_requests();
    let jobs = queue::fake();
    let _sc = sc(aliases(Some(&current())));
    let admin = User::factory().create().await?;
    create!(RepositorySecret {
        repository_id: Some(REPOSITORY_ID),
        owner: "moyn-dev",
        repo: "kitchen",
        name: "API_KEY",
        value: "a-branch-value-12345678",
        set_by: admin.id,
        set_at: laravel::now(),
    })
    .await?;

    launch(&app).await?;

    let log = stored_log().await?;
    assert!(log.contains("kitchen-setup.toml: from the branch issues/7"), "{log}");
    jobs.assert_not_pushed::<BakeRepositoryImage>();
    assert!(log.contains(&format!("Repository image {ALIAS}: up to date")), "{log}");
    // Only the Box image says whether it is stale: the default branch's files are not read for it.
    // Its kitchen-setup.toml is read once, for the Box's image (#472), and its mise.toml never.
    let default_reads: Vec<String> = http
        .sent()
        .iter()
        .filter(|request| request.url().contains("/contents/") && !request.url().contains("ref="))
        .map(|request| request.url().to_owned())
        .collect();
    assert_eq!(default_reads.len(), 1, "{default_reads:?}");
    assert!(
        default_reads[0].ends_with("/contents/kitchen-setup.toml"),
        "{default_reads:?}"
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_launch_on_a_branch_still_bakes_when_the_box_image_moved(app: Application) -> laravel::Result<()> {
    let _http = client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", a_writer())
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with(
            "api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7",
            json!({ "ref": "refs/heads/issues/7" }),
        )
        .with(
            "api.github.com/repos/moyn-dev/kitchen/contents/kitchen-setup.toml*",
            client::response().body("[tools]\n"),
        )
        .prevent_stray_requests();
    let jobs = queue::fake();
    let moved = RepositoryImage {
        base: "0123abcd".to_owned(),
        ..current()
    };
    let _sc = sc(aliases(Some(&moved)));

    launch(&app).await?;

    jobs.assert_pushed_times::<BakeRepositoryImage>(1);
    assert!(stored_log().await?.contains("the Box image moved since its bake"));

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_second_trigger_while_a_bake_waits_starts_no_second_bake(app: Application) -> laravel::Result<()> {
    let _http = github(a_writer(), None);
    let jobs = queue::fake();
    let _sc = sc(aliases(None));
    let user = User::factory().create().await?;
    repository_image::bake(&"moyn-dev/kitchen".parse()?, &user).await?;

    launch(&app).await?;

    jobs.assert_pushed_times::<BakeRepositoryImage>(1);
    assert_eq!(bakes().await?.len(), 1);
    assert!(stored_log().await?.contains("a bake of it is under way"));

    Ok(())
}

// The daily bake.

/// A writer's Launch that went well.
async fn launched(repository: &str, days_ago: i64, by: &User) -> laravel::Result<Job> {
    launch_job(repository, days_ago, by, JobState::Done, true).await
}

async fn launch_job(
    repository: &str,
    days_ago: i64,
    by: &User,
    state: JobState,
    by_writer: bool,
) -> laravel::Result<Job> {
    let (owner, repo) = repository.split_once('/').unwrap();
    create!(Job {
        kind: JobKind::Launch,
        machine: format!("{}-{repo}", by.login),
        user_id: by.id,
        owner: owner,
        repo: repo,
        state: state,
        by_writer: by_writer,
        created_at: Timestamp::from(laravel::now()) - (days_ago * 24).hours(),
    })
    .await
}

#[laravel::test(app = live_app)]
async fn every_repository_a_writer_launched_well_in_the_past_14_days_is_baked_once_a_day(
    _app: Application,
) -> laravel::Result<()> {
    let jobs = queue::fake();
    let (alice, bob) = (User::factory().create().await?, User::factory().create().await?);
    launched("moyn-dev/kitchen", 10, &alice).await?;
    launched("moyn-dev/kitchen", 3, &bob).await?;
    launched("moyn-dev/studio", 1, &alice).await?;
    launched("moyn-dev/old", 20, &alice).await?;
    // Newer Launches of kitchen that failed, or were a reader's, start nothing in their name.
    let carol = User::factory().create().await?;
    launch_job("moyn-dev/kitchen", 1, &carol, JobState::Failed, true).await?;
    launch_job("moyn-dev/kitchen", 1, &carol, JobState::Done, false).await?;
    // studio was baked two hours ago.
    create!(Job {
        kind: JobKind::Bake,
        machine: repository_image::bake_machine(&"moyn-dev/studio".parse()?).as_str(),
        user_id: alice.id,
        owner: "moyn-dev",
        repo: "studio",
        state: JobState::Done,
        created_at: Timestamp::from(laravel::now()) - 2.hours(),
    })
    .await?;

    repository_image::bake_when_due().await?;

    jobs.assert_pushed_times::<BakeRepositoryImage>(1);
    let started: Vec<Job> = bakes()
        .await?
        .into_iter()
        .filter(|job| job.state == JobState::Queued)
        .collect();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].repo, "kitchen");
    // For the starter of the newest Launch.
    assert_eq!(started[0].user_id, bob.id);

    // The next minute finds the bake it started.
    repository_image::bake_when_due().await?;
    jobs.assert_pushed_times::<BakeRepositoryImage>(1);

    Ok(())
}

/// With simulated GitHub no Launch goes well and there is no App, so a bake could only fail.
#[laravel::test(app = live_app)]
async fn no_daily_bake_without_a_writers_launch_that_went_well(_app: Application) -> laravel::Result<()> {
    let jobs = queue::fake();
    let alice = User::factory().create().await?;
    launch_job("moyn-dev/failed", 1, &alice, JobState::Failed, false).await?;
    launch_job("moyn-dev/failed-writer", 1, &alice, JobState::Failed, true).await?;
    launch_job("moyn-dev/read", 1, &alice, JobState::Done, false).await?;
    launch_job("moyn-dev/running", 1, &alice, JobState::Running, true).await?;

    repository_image::bake_when_due().await?;

    jobs.assert_not_pushed::<BakeRepositoryImage>();
    assert!(bakes().await?.is_empty());

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_writers_launch_that_went_well_counts_for_the_daily_bake(app: Application) -> laravel::Result<()> {
    let _http = github(a_writer(), None);
    let _queue = queue::fake();
    let _sc = sc(aliases(Some(&current())));

    assert!(launch(&app).await?.by_writer);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_readers_launch_does_not_count_for_the_daily_bake(app: Application) -> laravel::Result<()> {
    let _http = github(a_reader(), None);
    let _queue = queue::fake();
    let _sc = sc(aliases(None));

    assert!(!launch(&app).await?.by_writer);

    Ok(())
}

// Cleanup.

/// A Launch Project with the Box image, an image of `moyn-dev/kitchen` and two of a repository
/// nobody launched for 40 days, one of whose builds the alias names.
fn old_images() -> ProcessFake {
    process::fake()
        .with(
            "sc image alias list *",
            process::result().output(listed(&[
                ("kitchen-box-latest", "feedface", ""),
                ("kitchen-repo-moyn-dev-kitchen", "aaa", "x"),
                ("kitchen-repo-moyn-dev-kitchen-20261215-101500", "aaa", ""),
                ("kitchen-repo-moyn-dev-old", "bbb", "x"),
                ("kitchen-repo-moyn-dev-old-20261101-000000", "bbb", ""),
                ("kitchen-repo-moyn-dev-old-20261001-000000", "ccc", ""),
                ("kitchen-repo-moyn-dev-kitchen-extra-20261001-000000", "ddd", ""),
            ])),
        )
        .with("sc image rm *", "")
        .with("sc ls --json *", r#"{"listings":[{"entries":[]}]}"#)
        .prevent_stray_processes()
}

fn removed(processes: &ProcessFake) -> Vec<String> {
    processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .filter(|command| command.starts_with("sc image rm"))
        .collect()
}

#[laravel::test(app = live_app)]
async fn the_images_of_a_repository_not_launched_for_30_days_go(_app: Application) -> laravel::Result<()> {
    let processes = old_images();
    let alice = User::factory().create().await?;
    launched("moyn-dev/kitchen", 25, &alice).await?;
    launched("moyn-dev/old", 40, &alice).await?;

    assert_eq!(repository_image::remove_unlaunched(false).await?, 3);
    assert!(removed(&processes).is_empty(), "report mode removes nothing");

    assert_eq!(repository_image::remove_unlaunched(true).await?, 3);
    assert_eq!(
        removed(&processes),
        [
            "sc image rm kitchen-repo-moyn-dev-old --project boxes",
            "sc image rm kitchen-repo-moyn-dev-old-20261001-000000 --project boxes",
            "sc image rm kitchen-repo-moyn-dev-kitchen-extra-20261001-000000 --project boxes",
        ]
    );

    Ok(())
}

#[laravel::test(app = acting_app)]
async fn a_cleanup_run_in_act_mode_removes_the_old_images(_app: Application) -> laravel::Result<()> {
    let processes = old_images();
    let alice = User::factory().create().await?;
    launched("moyn-dev/kitchen", 25, &alice).await?;

    cleanup::start(None, None).await?;

    let run = CleanupRun::query().first().await?.expect("a run");
    let summary = run.summary.unwrap_or_default();
    assert!(summary.contains("3 old Repository images removed."), "{summary}");
    assert_eq!(removed(&processes).len(), 3);

    Ok(())
}

/// A job row whose owner and name are no repository (written by hand, or by an older Kitchen) is
/// skipped: it must not keep every other repository from its bake or its cleanup.
#[laravel::test(app = live_app)]
async fn a_job_whose_repository_does_not_parse_stops_neither_the_daily_bake_nor_the_cleanup(
    _app: Application,
) -> laravel::Result<()> {
    let jobs = queue::fake();
    let processes = old_images();
    let alice = User::factory().create().await?;
    launched("moyn-dev/kitchen", 2, &alice).await?;
    // Newer, so the daily bake meets it first.
    launched("moyn-dev/no such name", 1, &alice).await?;
    launched("moyn-dev/old", 40, &alice).await?;
    create!(Job {
        kind: JobKind::Bake,
        machine: "bakemoyndevnosuchname0000000",
        user_id: alice.id,
        owner: "moyn-dev",
        repo: "no such name",
        state: JobState::Queued,
    })
    .await?;

    repository_image::bake_when_due().await?;
    jobs.assert_pushed_times::<BakeRepositoryImage>(1);

    assert_eq!(repository_image::remove_unlaunched(true).await?, 3);
    assert_eq!(removed(&processes).len(), 3);

    Ok(())
}
