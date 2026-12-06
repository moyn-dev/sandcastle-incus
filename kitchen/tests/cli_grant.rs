//! The GitHub token `sc`'s reads ask GitHub with (#302): the CLI token's grant, read where it is,
//! and after a launch the access-only copy the launch leaves.

mod support;

use std::sync::{Arc, Mutex};

use laravel::auth::social::Token;
use laravel::testing::prelude::*;
use laravel::{cache, crypt};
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
