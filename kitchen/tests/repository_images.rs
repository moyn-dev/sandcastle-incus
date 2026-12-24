//! Repository images (#395): which image a Launch creates its Box from.

mod support;

use std::sync::{Arc, Mutex};

use app::actions::launch::{LaunchTarget, box_name};
use app::actions::repository_image::{self, RepositoryImage};
use app::jobs::LaunchBox;
use app::models::{BoxRecord, Job, JobKind, JobLine, JobState, User};
use laravel::auth::social::Token;
use laravel::crypt;
use laravel::http::client;
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::queue;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::github_app::*;

const PROJECT: &str = "/sc/acme/boxes";
const BOX: &str = "bob-kitchen-7";
const ALIAS: &str = "kitchen-repo-moyn-dev-kitchen";
const BUILD: &str = "kitchen-repo-moyn-dev-kitchen-20261215-101500";
/// The full fingerprint of the image the alias names when the Launch checks it.
const FINGERPRINT: &str = "beefcafe00112233445566778899aabbccddeeff00112233445566778899aabb";
const PAIRING_TOKEN: &str = "ghu_PairingToken1234567890";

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

/// The image of `moyn-dev/kitchen`, holding clones of `siblings`.
fn image(siblings: &[&str]) -> RepositoryImage {
    RepositoryImage {
        alias: ALIAS.to_owned(),
        repository: REPOSITORY_ID,
        build: BUILD.to_owned(),
        base: "feedface".to_owned(),
        setup: repository_image::setup_hash(None, None),
        secrets: repository_image::secrets_hash([]),
        siblings: siblings.iter().map(|sibling| (*sibling).to_owned()).collect(),
        tools: None,
    }
}

/// `sc image alias list --json` of a Launch Project with the Box image and, when there is one,
/// the repository's image.
fn aliases(image: Option<&RepositoryImage>) -> String {
    let mut listed = vec![
        json!({ "name": "kitchen-box-latest", "fingerprint": "feedface", "description": "The Box image Launches start from" }),
    ];
    if let Some(image) = image {
        listed.push(json!({ "name": BUILD, "fingerprint": FINGERPRINT, "description": "" }));
        listed.push(json!({ "name": ALIAS, "fingerprint": FINGERPRINT, "description": image.description() }));
    }

    Value::Array(listed).to_string()
}

type Machines = Arc<Mutex<Vec<&'static str>>>;

fn listing(machines: &Machines) -> String {
    let entries: Vec<Value> = machines
        .lock()
        .unwrap()
        .iter()
        .map(|name| json!({ "name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5" }))
        .collect();

    json!({ "listings": [{ "path": PROJECT, "level": "project", "entries": entries }] }).to_string()
}

fn box_output() -> String {
    format!(
        "== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\nThread path: /threads/abc\n== 5. pairing\n\
         Pairing URL: http://0.0.0.0:3773/pair#token={PAIRING_TOKEN}\nApp link: t3code://pair?token={PAIRING_TOKEN}\n"
    )
}

/// A Launch Project whose aliases are `aliases`, where a create from the repository's image, by
/// its fingerprint, succeeds when `image_creates`. A create by the alias would take whatever the
/// alias names by then: it is answered with an image nobody checked.
fn sc(machines: &Machines, aliases: String, image_creates: bool) -> ProcessFake {
    let listed = machines.clone();
    let created = machines.clone();
    let from_image = machines.clone();
    let moved = machines.clone();

    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            process::result().output(listing(&listed))
        })
        .with("sc image alias list *", process::result().output(aliases))
        .with(
            format!("sc create * --image {FINGERPRINT} *").as_str(),
            move |_: &Invocation| {
                if image_creates {
                    from_image.lock().unwrap().push(BOX);
                    process::result().output("Machine created.\n")
                } else {
                    process::result()
                        .error_output("Error: Failed instance creation: image not found\n")
                        .exit_code(1)
                }
            },
        )
        .with(
            format!("sc create * --image {ALIAS} *").as_str(),
            move |_: &Invocation| {
                moved.lock().unwrap().push(BOX);
                process::result().output("Machine created from the build a later bake moved the alias to.\n")
            },
        )
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push(BOX);
            process::result().output("Machine created.\n")
        })
        .with(format!("sc connect -q {PROJECT}/{BOX} -- true").as_str(), "")
        .with("sc connect -q * tar -x -C *", "")
        .with("sc connect -q *box.sh secrets*", box_output())
        .prevent_stray_processes()
}

fn github(answer: Value) -> client::HttpFake {
    client::fake()
        .with("api.github.com/repos/moyn-dev/kitchen", answer)
        .with(MINT_PATH, mints(REPOSITORY_ID, "moyn-dev/kitchen"))
        .with("api.github.com/repos/moyn-dev/kitchen/git/ref/heads/issues/7", 404)
        .with("api.github.com/repos/moyn-dev/kitchen/contents/*", 404)
        .prevent_stray_requests()
}

async fn recorded_launch() -> laravel::Result<Job> {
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

    create!(Job {
        kind: JobKind::Launch,
        machine: name.as_str(),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Queued,
    })
    .await
}

fn github_token() -> laravel::Result<String> {
    crypt::encrypt(Token {
        access: "ghu_LauncherToken1234567890".to_owned(),
        refresh: Some("ghr_LauncherRefresh1234567890".to_owned()),
        expires_at: Some(laravel::time::Timestamp::from_second(4_000_000_000)?),
        scopes: Vec::new(),
    })
}

async fn launch(app: &Application) -> laravel::Result<Job> {
    let job = recorded_launch().await?;
    app.job(LaunchBox {
        job: job.clone(),
        token: github_token()?,
        thread: None,
        link_to_hub: None,
        update_t3: None,
    })
    .await
    .assert_succeeded();

    Job::find_or_fail(job.id).await
}

async fn stored_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;

    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

fn created(processes: &ProcessFake) -> Vec<String> {
    processes
        .ran()
        .iter()
        .map(|process| process.command().to_owned())
        .filter(|command| command.starts_with("sc create "))
        .collect()
}

fn create_from(image: &str) -> String {
    format!("sc create {PROJECT}/{BOX} --image {image} --port 3773 --nesting --kvm")
}

#[laravel::test(app = live_app)]
async fn a_launcher_who_can_write_gets_a_box_from_the_repository_image_it_checked(
    app: Application,
) -> laravel::Result<()> {
    let _http = github(a_writer());
    let _queue = queue::fake();
    let processes = sc(&Machines::default(), aliases(Some(&image(&[]))), true);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?} {}", job.failure, stored_log().await?);
    // By the fingerprint the Launch checked: a bake may move the alias before the create.
    assert_eq!(created(&processes), [create_from(FINGERPRINT)]);
    let log = stored_log().await?;
    assert!(
        log.contains(&format!(
            "creating from {ALIAS} (Repository image {BUILD}), with nesting, with /dev/kvm\n"
        )),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_launcher_who_can_only_read_gets_a_box_from_the_box_image(app: Application) -> laravel::Result<()> {
    let _http = github(a_reader());
    let _queue = queue::fake();
    let processes = sc(&Machines::default(), aliases(Some(&image(&[]))), true);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?} {}", job.failure, stored_log().await?);
    assert_eq!(created(&processes), [create_from("kitchen-box-latest")]);
    // A reader's Launch does not even look: the image may hold what a reader may not have.
    processes.assert_not_ran("sc image alias *");
    let log = stored_log().await?;
    assert!(
        log.contains("creating from kitchen-box-latest, with nesting, with /dev/kvm\n"),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn an_image_holding_a_sibling_this_launch_does_not_reach_is_not_used(app: Application) -> laravel::Result<()> {
    let _http = github(a_writer());
    let _queue = queue::fake();
    let processes = sc(&Machines::default(), aliases(Some(&image(&["studio"]))), true);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?} {}", job.failure, stored_log().await?);
    assert_eq!(created(&processes), [create_from("kitchen-box-latest")]);
    let log = stored_log().await?;
    assert!(
        log.contains(&format!(
            "Repository image {ALIAS}: it holds studio, which this launch's token does not reach"
        )),
        "{log}"
    );

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_repository_without_an_image_gets_a_box_from_the_box_image(app: Application) -> laravel::Result<()> {
    let _http = github(a_writer());
    let _queue = queue::fake();
    let processes = sc(&Machines::default(), aliases(None), true);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?} {}", job.failure, stored_log().await?);
    assert_eq!(created(&processes), [create_from("kitchen-box-latest")]);

    Ok(())
}

#[laravel::test(app = live_app)]
async fn a_create_that_fails_from_the_repository_image_falls_back_to_the_box_image(
    app: Application,
) -> laravel::Result<()> {
    let _http = github(a_writer());
    let _queue = queue::fake();
    let processes = sc(&Machines::default(), aliases(Some(&image(&[]))), false);

    let job = launch(&app).await?;

    assert_eq!(job.state, JobState::Done, "{:?} {}", job.failure, stored_log().await?);
    let created = created(&processes);
    assert_eq!(created.first(), Some(&create_from(FINGERPRINT)));
    assert_eq!(created.last(), Some(&create_from("kitchen-box-latest")));
    let log = stored_log().await?;
    assert!(
        log.contains("!! no Box from the Repository image; the next try is from kitchen-box-latest"),
        "{log}"
    );

    Ok(())
}
