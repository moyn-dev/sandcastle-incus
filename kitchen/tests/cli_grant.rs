//! The GitHub token `sc`'s reads ask GitHub with (#302): the CLI token's grant, read where it is,
//! and after a launch the access-only copy the launch leaves.

mod support;

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Wake, Waker};
use std::time::Duration;

use laravel::auth::social::Token;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::{cache, crypt, db};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use support::cli::*;

fn alice() -> Person {
    Person::new("alice")
        .reads("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7,moyn-dev/kitchen#9")
}

fn bob() -> Person {
    Person::new("bob")
        .reads("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7")
}

/// Bob's job, which Alice sees only by asking GitHub whether she reads its repository.
async fn bobs_job(app: &Application) -> u64 {
    let bob = cli_token(app, &bob()).await;

    launch(app, &bob, "kitchen#7").await.assert_status(202).json()["job"]
        .as_u64()
        .expect("a job id")
}

#[laravel::test(app = simulated_app)]
async fn a_read_leaves_the_grant_for_the_next_launch(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let job = bobs_job(&app).await;
    let alice = cli_token(&app, &alice()).await;

    get(&app, &alice, &format!("/api/cli/jobs/{job}")).await.assert_ok();
    get(&app, &alice, &format!("/api/cli/jobs/{job}")).await.assert_ok();

    assert!(grant_kept(&alice).await?, "a read took the grant");
    launch(&app, &alice, "kitchen#7")
        .await
        .assert_status(202)
        .assert_json(json!({ "state": "launching", "machine": "alice-kitchen-7" }));

    Ok(())
}

#[derive(Deserialize)]
struct Kept {
    token: Token,
    until: Timestamp,
}

#[laravel::test(app = simulated_app)]
async fn a_launch_leaves_an_access_only_copy_that_reads_use_and_no_launch_can(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let job = bobs_job(&app).await;
    let alice = cli_token(&app, &alice()).await;

    launch(&app, &alice, "kitchen#7").await.assert_status(202);

    assert!(!grant_kept(&alice).await?, "the grant went to the Box");
    get(&app, &alice, &format!("/api/cli/jobs/{job}")).await.assert_ok();
    launch(&app, &alice, "kitchen#9")
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));

    let hash: String = Sha256::digest(&alice)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let stored: String = cache::store("database")?
        .get(&format!("cli-grant:read:{hash}"))
        .await?
        .expect("the access-only copy");
    assert!(!stored.contains("simulated_refresh_token"), "the copy is not encrypted");
    let kept: Kept = crypt::decrypt(&stored)?;
    assert!(kept.token.refresh.is_none(), "the copy holds a refresh token");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_copy_ends_with_the_grants_hour_and_a_read_then_answers_428(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let job = bobs_job(&app).await;
    let alice = cli_token(&app, &alice()).await;
    launch(&app, &alice, "kitchen#7").await.assert_status(202);

    app.travel(61.minutes());

    get(&app, &alice, &format!("/api/cli/jobs/{job}"))
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));
    assert!(!read_copy_kept(&alice).await?, "the copy outlived the grant's hour");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn signing_out_drops_the_copy(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let alice = cli_token(&app, &alice()).await;
    launch(&app, &alice, "kitchen#7").await.assert_status(202);
    assert!(read_copy_kept(&alice).await?);

    delete(&app, &alice, "/api/cli/token").await.assert_no_content();

    assert!(!read_copy_kept(&alice).await?, "the copy outlived its CLI token");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_renewal_replaces_the_copy_with_the_new_grant(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let browser = sign_in(&app, &alice()).await;
    let alice_token = cli_token_approved_by(&app, &browser).await;
    launch(&app, &alice_token, "kitchen#7").await.assert_status(202);

    let browser = sign_in(&app, &alice()).await;
    let started = app
        .post("/api/cli/sign-ins")
        .token(&alice_token)
        .json(json!({ "name": "sc" }))
        .await
        .json();
    app.post("/cli")
        .with_cookies_from(&browser)
        .form([("code", started["user_code"].as_str().unwrap())])
        .await
        .assert_ok();
    app.post("/api/cli/sign-ins/poll")
        .json(json!({ "secret": started["secret"] }))
        .await
        .assert_ok();

    assert!(grant_kept(&alice_token).await?);
    assert!(
        !read_copy_kept(&alice_token).await?,
        "an old copy stayed beside the new grant"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_starter_of_a_launch_gets_its_links_and_nobody_else_does(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let bob_token = cli_token(&app, &bob()).await;
    let job = launch(&app, &bob_token, "kitchen#7").await.json()["job"]
        .as_u64()
        .unwrap();
    let alice = cli_token(&app, &alice()).await;

    get(&app, &bob_token, &format!("/api/cli/jobs/{job}"))
        .await
        .assert_ok()
        .assert_json(json!({ "kind": "launch", "links": { "app_link": "t3code://pair?token=abc" } }));
    get(&app, &alice, &format!("/api/cli/jobs/{job}"))
        .await
        .assert_ok()
        .assert_json_missing_path("links");

    Ok(())
}

/// The contract: every error body is `{"error": "<a sentence>"}`. The framework renders a refusal
/// as `{"message": …}`, so each kind of refusal is pinned here: a finder's plain `404` and `403`,
/// a `403` with words of its own, and a policy's `authorize`.
#[laravel::test(app = simulated_app)]
async fn a_refusal_of_each_kind_has_the_shared_shape(app: Application) -> laravel::Result<()> {
    cli_token(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let stop = format!("/api/cli/boxes/{}/stop", record.machine);
    let wanda = cli_token(&app, &Person::new("wanda").writes("moyn-dev/kitchen")).await;
    let sam = cli_token(&app, &Person::new("sam").reads("moyn-dev/other")).await;

    post(&app, &sam, &stop, json!({}))
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "error": "There is no such thing, or you may not see it." }));
    post(&app, &wanda, &stop, json!({}))
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "error": "You see this, and you may not do that to it." }));
    get(&app, &wanda, "/api/cli/repositories/moyn-dev/kitchen/secrets")
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "error": "Only an admin of moyn-dev/kitchen on GitHub may set its secrets." }));
    get(&app, &wanda, "/api/cli/admin/github-app")
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "error": "This action is unauthorized." }));
    put(&app, &wanda, "/api/cli/cleanup/mode", json!({ "mode": "act" }))
        .await
        .assert_status(403)
        .assert_exact_json(json!({ "error": "Only a Kitchen admin may change Cleanup's mode or run it." }));

    Ok(())
}

/// An application whose database commits and has more than one connection, so that a request
/// the test holds half-way does not keep the one connection of a refreshed database from the
/// request that runs meanwhile.
fn committing_app() -> Application {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let file = std::env::temp_dir().join(format!(
        "kitchen-grant-test-{}-{}.sqlite",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    ));

    app::testing::committing(&format!("sqlite://{}?mode=rwc", file.display()))
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

/// The test's database file, migrated, and removed when the test ends, however it ends.
struct OwnDatabase(String);

impl OwnDatabase {
    async fn migrated(app: &Application) -> laravel::Result<Self> {
        let file = db::query!("select file from pragma_database_list where name = 'main'")
            .scalar::<String>()
            .await?
            .expect("the test database is a file");
        let database = Self(file);
        app.command("migrate --force").await.assert_successful();

        Ok(database)
    }
}

impl Drop for OwnDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
        }
    }
}

#[derive(Default)]
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Runs `request` one step at a time until `reached` says it is where the test wants it, and
/// leaves it there: nothing more of it runs until the test awaits it. So a second request can
/// run from start to end between two steps of the first.
///
/// A step ends where the request waits for the database. The test looks only after the request
/// was woken, which is when the statement it waited for is through.
async fn hold<R, Reached>(request: &mut Pin<&mut impl Future<Output = R>>, reached: impl Fn() -> Reached)
where
    Reached: Future<Output = laravel::Result<bool>>,
{
    loop {
        let woken = Arc::new(Woken::default());
        let waker = Waker::from(woken.clone());
        assert!(
            request.as_mut().poll(&mut Context::from_waker(&waker)).is_pending(),
            "the request ended before the point it was to be held at"
        );
        while !woken.0.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        if reached().await.expect("the cache answers") {
            return;
        }
    }
}

async fn grant_taken(token: &str) -> laravel::Result<bool> {
    Ok(!grant_kept(token).await?)
}

/// When the grant stored for the token ends.
async fn grant_until(token: &str) -> laravel::Result<Timestamp> {
    let stored: String = cache::store("database")?
        .get(&grant_key(token))
        .await?
        .expect("a grant");
    let kept: Kept = crypt::decrypt(&stored)?;

    Ok(kept.until)
}

/// A renewal of `token` up to its approval: what the CLI polls with.
async fn approved_renewal(app: &Application, person: &Person, token: &str) -> String {
    let browser = sign_in(app, person).await;
    let started = app
        .post("/api/cli/sign-ins")
        .token(token)
        .json(json!({ "name": "sc" }))
        .await
        .json();
    app.post("/cli")
        .with_cookies_from(&browser)
        .form([("code", started["user_code"].as_str().unwrap())])
        .await
        .assert_ok();

    started["secret"].as_str().unwrap().to_owned()
}

async fn collect(app: &Application, secret: &str) -> TestResponse {
    app.post("/api/cli/sign-ins/poll")
        .json(json!({ "secret": secret }))
        .await
}

/// A launch that starts no Box puts its grant back. The person signs out while the launch has
/// the grant: the grant, with its refresh token, must not come back for a token that is gone.
#[laravel::test(app = committing_app)]
async fn a_sign_out_during_a_launch_leaves_no_grant_at_rest(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::migrated(&app).await?;
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let alice = cli_token(&app, &alice()).await;

    let mut refused = pin!(launch(&app, &alice, "kitchen#99"));
    hold(&mut refused, || grant_taken(&alice)).await;
    delete(&app, &alice, "/api/cli/token").await.assert_no_content();
    refused.await.assert_status(422);

    assert!(
        !grant_kept(&alice).await?,
        "the launch put the grant back after the sign-out"
    );

    Ok(())
}

/// The sign-out is held where it has removed the access-only copy, and a launch that had the
/// grant already starts its Box then. Its copy must not outlive the sign-out.
#[laravel::test(app = committing_app)]
async fn a_launch_during_a_sign_out_leaves_no_copy_at_rest(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::migrated(&app).await?;
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let alice = cli_token(&app, &alice()).await;
    // Something under the copy's key, so the test sees the sign-out remove it.
    cache::store("database")?
        .put(&read_copy_key(&alice), "an earlier copy".to_owned(), 1.hour())
        .await?;

    let mut launching = pin!(launch(&app, &alice, "kitchen#7"));
    hold(&mut launching, || grant_taken(&alice)).await;
    let mut leaving = pin!(delete(&app, &alice, "/api/cli/token"));
    hold(&mut leaving, || async { Ok(!read_copy_kept(&alice).await?) }).await;
    launching.await.assert_status(202);
    leaving.await.assert_no_content();

    assert!(
        !read_copy_kept(&alice).await?,
        "the launch left a copy for a token that is gone"
    );

    Ok(())
}

/// A renewal's grant moves to the token when the CLI collects it. The person signs out in
/// between: the new grant must not land under a token that is gone.
#[laravel::test(app = committing_app)]
async fn a_sign_out_while_a_renewal_is_collected_leaves_no_grant_at_rest(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::migrated(&app).await?;
    let token = cli_token(&app, &alice()).await;
    drop_grant(&token).await?;
    let secret = approved_renewal(&app, &alice(), &token).await;
    let sign_in_grant = format!("cli-grant:sign-in:{}", sha256(&secret));

    let mut collecting = pin!(collect(&app, &secret));
    hold(&mut collecting, || async {
        Ok(!cache::store("database")?.has(&sign_in_grant).await?)
    })
    .await;
    delete(&app, &token, "/api/cli/token").await.assert_no_content();
    collecting.await;

    assert!(
        !grant_kept(&token).await?,
        "the renewal's grant was kept for a token that is gone"
    );

    Ok(())
}

/// A launch takes the grant, the person renews, and the launch is refused and puts its grant
/// back. The renewal's grant is the newer one and stays.
#[laravel::test(app = committing_app)]
async fn a_launch_does_not_put_its_grant_back_over_a_renewals(app: Application) -> laravel::Result<()> {
    let _database = OwnDatabase::migrated(&app).await?;
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(&app, &alice()).await;

    let mut refused = pin!(launch(&app, &token, "kitchen#99"));
    hold(&mut refused, || grant_taken(&token)).await;
    app.travel(10.minutes());
    let secret = approved_renewal(&app, &alice(), &token).await;
    collect(&app, &secret).await.assert_ok();
    let renewed_until = grant_until(&token).await?;
    refused.await.assert_status(422);

    assert_eq!(
        grant_until(&token).await?,
        renewed_until,
        "the older grant replaced the renewal's"
    );

    Ok(())
}

async fn refused_with_context() -> laravel::Result<Response> {
    Err(laravel::abort_with(409, "That Box is busy.").context("stopping bob-kitchen-7 for job 41 failed"))
}

fn app_with_a_refusal_that_has_context() -> Application {
    kitchen()
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/cli/probe/refusal", refused_with_context);
            });
        })
        .create()
}

/// `Error::context` is for the logs and the developer. `sc` prints an error body's sentence, so
/// the words of a context never go into one.
#[laravel::test(app = app_with_a_refusal_that_has_context)]
async fn the_context_of_a_refusal_never_reaches_sc(app: Application) {
    let answer = app.get("/api/cli/probe/refusal").await;

    answer.assert_status(409).assert_dont_see("job 41");
    answer.assert_exact_json(json!({ "error": "That cannot be done now." }));
}
