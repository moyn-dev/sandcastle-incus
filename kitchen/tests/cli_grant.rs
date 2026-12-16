//! The GitHub token `sc`'s reads and launches ask GitHub with (#302): the CLI token's grant, read
//! where it is and left there for the next one.

mod support;

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Wake, Waker};
use std::time::Duration;

use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::{cache, db};
use serde_json::json;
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

#[laravel::test(app = simulated_app)]
async fn a_launch_leaves_the_grant_for_the_next_launch_and_the_reads(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let job = bobs_job(&app).await;
    let alice = cli_token(&app, &alice()).await;

    launch(&app, &alice, "kitchen#7").await.assert_status(202);

    assert!(grant_kept(&alice).await?, "the launch used up the grant");
    get(&app, &alice, &format!("/api/cli/jobs/{job}")).await.assert_ok();
    launch(&app, &alice, "kitchen#9")
        .await
        .assert_status(202)
        .assert_json(json!({ "state": "launching", "machine": "alice-kitchen-9" }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_grant_ends_with_its_hour_and_a_launch_and_a_read_then_answer_428(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let _processes = launch_project(&machines).prevent_stray_processes();
    let job = bobs_job(&app).await;
    let alice = cli_token(&app, &alice()).await;
    launch(&app, &alice, "kitchen#7").await.assert_status(202);

    app.travel(61.minutes());

    launch(&app, &alice, "kitchen#9")
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));
    get(&app, &alice, &format!("/api/cli/jobs/{job}"))
        .await
        .assert_status(428)
        .assert_exact_json(json!({ "error": "github_token_needed" }));
    assert!(!grant_kept(&alice).await?, "the grant outlived its hour");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_starter_of_a_launch_gets_its_links_and_nobody_else_does(app: Application) -> laravel::Result<()> {
    let machines: Machines = Arc::new(Mutex::new(Vec::new()));
    let unused = include_str!("fixtures/t3-unused.txt");
    let _processes = launch_project(&machines)
        .with(
            "sc connect -q *bash -s*",
            laravel::process::sequence([unused.to_owned(), unused.replace("pair-123", "another-pairing")]),
        )
        .prevent_stray_processes();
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

    get(&app, &bob_token, &format!("/api/cli/jobs/{job}"))
        .await
        .assert_ok()
        .assert_dont_see("token=abc")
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
