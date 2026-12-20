//! The Dockerfile images of the Launch Project (#472): the collection of those nothing needs, a
//! Launch's lease, the job page's image state and its Rebuild button. `sc` is a fake Launch
//! Project with images and aliases.

mod support;

use std::sync::{Arc, Mutex};

use app::actions::dockerfile_images;
use app::jobs::RebuildDockerfileImage;
use app::models::{BoxRecord, Job, JobKind, JobState, User};
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::queue;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use support::cli::*;

const KEY_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const KEY_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn fp(digit: char) -> String {
    digit.to_string().repeat(64)
}

fn main_alias(key: &str) -> String {
    format!("kitchen-dockerfile-{}", &key[..32])
}

#[derive(Default)]
struct Store {
    /// Fingerprint, hours old, description.
    images: Vec<(String, i64, String)>,
    aliases: Vec<(String, String)>,
}

type Shared = Arc<Mutex<Store>>;

fn built(digit: char, key: &str, hours: i64) -> (String, i64, String) {
    (
        fp(digit),
        hours,
        format!("kitchen-dockerfile key={key} recipe=r repository=42 commit=c0mm1t{digit}"),
    )
}

/// Repository 42 built KEY_A twice (1 then 2), then KEY_B (3); an unaliased leftover (4); an old
/// KEY_A image a Box still runs (5); a stock image (9).
fn launch_project() -> Shared {
    Arc::new(Mutex::new(Store {
        images: vec![
            built('1', KEY_A, 300),
            built('2', KEY_A, 200),
            built('3', KEY_B, 100),
            built('4', KEY_B, 150),
            built('5', KEY_A, 250),
            (fp('9'), 900, "Sandcastle box image".to_owned()),
        ],
        aliases: vec![
            (format!("kitchen-dockerfile-previous-{}", &KEY_A[..32]), fp('1')),
            (main_alias(KEY_A), fp('2')),
            (main_alias(KEY_B), fp('3')),
            ("kitchen-box-latest".to_owned(), fp('9')),
        ],
    }))
}

fn sc(store: &Shared) -> ProcessFake {
    let listed = store.clone();
    let aliased = store.clone();
    let removed = store.clone();
    process::fake()
        .with("sc image list --all *", move |_: &Invocation| {
            let now = Timestamp::from(laravel::now());
            let images: Vec<Value> = listed
                .lock()
                .unwrap()
                .images
                .iter()
                .map(|(fingerprint, hours, description)| {
                    json!({"name": "", "fingerprint": fingerprint, "size": 1,
                        "createdAt": (now - hours.hours()).to_string(), "description": description})
                })
                .collect();
            process::result().output(Value::from(images).to_string())
        })
        .with("sc image alias list *", move |_: &Invocation| {
            let aliases: Vec<Value> = aliased
                .lock()
                .unwrap()
                .aliases
                .iter()
                .map(|(name, fingerprint)| json!({"name": name, "fingerprint": fingerprint, "description": ""}))
                .collect();
            process::result().output(Value::from(aliases).to_string())
        })
        .with("sc image rm *", move |invocation: &Invocation| {
            let fingerprint = invocation.arguments()[2].to_string_lossy().into_owned();
            let mut store = removed.lock().unwrap();
            store.images.retain(|(found, _, _)| *found != fingerprint);
            store.aliases.retain(|(_, found)| *found != fingerprint);
            process::result()
        })
        .prevent_stray_processes()
}

fn left(store: &Shared) -> Vec<String> {
    let mut left: Vec<String> = store
        .lock()
        .unwrap()
        .images
        .iter()
        .map(|(fingerprint, _, _)| fingerprint[..1].to_owned())
        .collect();
    left.sort();
    left
}

async fn record_running(digit: char) -> laravel::Result<BoxRecord> {
    let user = User::factory().create().await?;
    create!(BoxRecord {
        machine: "bob-kitchen-7",
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: 7_u64,
        branch: "issues/7",
        launched_at: laravel::now(),
        dockerfile_alias: Some(main_alias(KEY_A)),
        dockerfile_fingerprint: Some(fp(digit)),
    })
    .await
}

#[laravel::test(app = simulated_app)]
async fn the_collection_keeps_what_is_current_named_or_leased_and_deletes_the_rest(
    _app: Application,
) -> laravel::Result<()> {
    let store = launch_project();
    let processes = sc(&store);
    record_running('5').await?;

    let collected = dockerfile_images::collect(dockerfile_images::Collect::default()).await?;

    // KEY_A's two images (1, 2) are no repository's current one and nothing names them; the
    // unaliased leftover (4) goes too. KEY_B's current image (3), the Box's (5) and the stock
    // image (9) stay.
    assert_eq!(left(&store), ["3", "5", "9"]);
    assert_eq!(collected.deleted.len(), 3);
    assert!(collected.failed.is_empty());
    assert!(
        processes
            .ran()
            .iter()
            .filter(|ran| ran.command().starts_with("sc image rm "))
            .all(|ran| ran.command().contains(" --project boxes"))
    );

    // A second collection finds nothing more to do.
    let again = dockerfile_images::collect(dockerfile_images::Collect::default()).await?;
    assert!(again.deleted.is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_lease_keeps_an_image_the_collection_would_delete(_app: Application) -> laravel::Result<()> {
    let store = launch_project();
    let _processes = sc(&store);

    // A Launch that chose KEY_A's image just before KEY_B's build set its alias.
    let leased = dockerfile_images::lease(&main_alias(KEY_A), 77).await?;
    assert_eq!(leased, Some(fp('2')));
    assert_eq!(dockerfile_images::lease("kitchen-dockerfile-nothing", 77).await?, None);

    let collected = dockerfile_images::collect(dockerfile_images::Collect::default()).await?;
    assert!(collected.kept.contains(&fp('2')), "{collected:?}");
    // No Box runs 5 here, so it goes; the leased 2 stays.
    assert_eq!(left(&store), ["2", "3", "9"]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_job_page_shows_the_boxs_image_and_its_drift_and_admins_get_a_rebuild(
    app: Application,
) -> laravel::Result<()> {
    let _queue = queue::fake().only::<RebuildDockerfileImage>();
    let store = launch_project();
    let _processes = sc(&store);
    let bob = sign_in(&app, &Person::new("bob").reads("moyn-dev/kitchen")).await;
    let user = User::first_where(User::login.eq("bob")).await?.unwrap();
    let record = record_running('2').await?;
    laravel::model::update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) { user_id: user.id }).await?;
    let job = create!(Job {
        kind: JobKind::Launch,
        machine: "bob-kitchen-7",
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Done,
    })
    .await?;

    let page = app
        .get(format!("/jobs/{}", job.id))
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia();
    page.component("Jobs/Show").deferred("default", &["image"]);
    let image = page.reload_only(&["image"]).await;
    image
        .equals("image.alias", main_alias(KEY_A))
        .equals("image.fingerprint", fp('2'))
        .equals("image.commit", "c0mm1t2")
        .equals("image.current.alias", main_alias(KEY_B))
        .equals("image.current.fingerprint", fp('3'))
        .equals("image.drift", "key_changed")
        .equals("image.rebuild_path", Value::Null)
        .etc();

    // Bob is no Kitchen admin: the button is not his, and neither is the route.
    app.post("/moyn-dev/kitchen/image/rebuilds")
        .with_cookies_from(&bob)
        .await
        .assert_forbidden();
    app.assert_database_count("box_jobs", 1).await;

    Ok(())
}

fn admin_app() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada").create()
}

#[laravel::test(app = admin_app)]
async fn a_kitchen_admin_rebuilds_from_the_job_page(app: Application) -> laravel::Result<()> {
    let jobs = queue::fake().only::<RebuildDockerfileImage>();
    let store = launch_project();
    let _processes = sc(&store);
    let ada = sign_in(&app, &Person::new("ada").reads("moyn-dev/kitchen")).await;
    let user = User::first_where(User::login.eq("ada")).await?.unwrap();
    let record = record_running('2').await?;
    laravel::model::update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) { user_id: user.id }).await?;
    let launch = create!(Job {
        kind: JobKind::Launch,
        machine: "bob-kitchen-7",
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Done,
    })
    .await?;

    let page = app
        .get(format!("/jobs/{}", launch.id))
        .with_cookies_from(&ada)
        .await
        .assert_inertia();
    page.reload_only(&["image"])
        .await
        .equals("image.rebuild_path", "/moyn-dev/kitchen/image/rebuilds")
        .etc();

    let started = app
        .post("/moyn-dev/kitchen/image/rebuilds")
        .with_cookies_from(&ada)
        .await;
    let rebuild = Job::first_where(Job::kind.eq(JobKind::Rebuild))
        .await?
        .expect("the rebuild's job");
    started.assert_redirect_to(format!("/jobs/{}", rebuild.id));
    jobs.assert_pushed_times::<RebuildDockerfileImage>(1);

    // A second click finds the rebuild and starts nothing.
    app.post("/moyn-dev/kitchen/image/rebuilds")
        .with_cookies_from(&ada)
        .await
        .assert_redirect_to(format!("/jobs/{}", rebuild.id));
    jobs.assert_pushed_times::<RebuildDockerfileImage>(1);

    Ok(())
}
