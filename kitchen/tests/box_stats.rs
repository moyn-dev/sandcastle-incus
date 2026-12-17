//! The statistics pages (#427): who sees which Box's, what they show, and that no page runs `sc`.

mod support;

use app::actions::box_github;
use app::actions::launch::Siblings;
use laravel::model::update;
use laravel::process;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::Value;
use support::cli::*;
use support::stats::{THREAD_TITLE, seed, seed_unchanged};

/// A Kitchen whose operator set a keep time for archives.
fn ninety_day_app() -> Application {
    kitchen().with_env("KITCHEN_ARCHIVE_DAYS", "90").create()
}

fn admin_app() -> Application {
    kitchen().with_env("KITCHEN_ADMINS", "ada").create()
}

fn lena() -> Person {
    Person::new("lena")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#7,moyn-dev/kitchen#9")
}

fn ada() -> Person {
    Person::new("ada").reads("moyn-dev/kitchen")
}

fn bob() -> Person {
    Person::new("bob").writes("moyn-dev/other").issues("moyn-dev/other#1")
}

fn carol() -> Person {
    Person::new("carol")
}

fn stats_of(page: &TestResponse) -> Value {
    page.assert_inertia().prop("stats").expect("stats").clone()
}

fn machines(page: &TestResponse) -> Vec<String> {
    page.assert_inertia()
        .prop("boxes")
        .and_then(Value::as_array)
        .expect("rows")
        .iter()
        .map(|row| row["machine"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>()
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names
}

fn row_of(page: &TestResponse, machine: &str) -> Value {
    page.assert_inertia()
        .prop("boxes")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().find(|row| row["machine"] == machine))
        .expect("a row")
        .clone()
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_sees_the_box_over_a_range_with_gaps_as_null_and_runs_no_sc(
    app: Application,
) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    app.freeze_second();
    seed(record.id, 1).await?;
    let processes = process::fake().prevent_stray_processes();

    let page = app.get("/boxes/lena-kitchen-7/stats").with_cookies_from(&lena).await;

    page.assert_ok()
        .assert_inertia()
        .component("Boxes/Stats")
        .equals("machine", "lena-kitchen-7")
        .equals("box_id", format!("B-{}", record.id))
        .equals("state", "live")
        .equals("archive", Value::Null)
        .equals("reach", true)
        .equals("range", "24h")
        .equals("step_seconds", 900)
        .equals("ranges", serde_json::json!(["1h", "6h", "24h", "7d", "30d"]))
        .etc();
    let stats = stats_of(&page);
    let buckets = stats["buckets"].as_array().expect("buckets");
    assert_eq!(buckets.len(), 96);
    assert_eq!(buckets[0]["cpu_percent"], Value::Null);
    assert_eq!(buckets[0]["tokens"], Value::Null);
    let totals = &stats["totals"];
    assert_eq!(totals["cpu_percent"], 50.0);
    assert_eq!(totals["disk_read_bytes"], 12_000);
    assert_eq!(totals["net_rx_bytes"], 1_200);
    assert_eq!(totals["tokens"], 2_200);
    assert_eq!(totals["cached_tokens"], 1_000);
    assert_eq!(totals["tool_calls"], 8);
    assert_eq!(stats["memory_peak_bytes"], 2_i64 << 30);
    assert_eq!(stats["stale"], false);
    assert_eq!(stats["agents"][0]["agent"], "claude");
    assert_eq!(stats["agents"][0]["tool_calls"], 8);
    assert_eq!(stats["models"][0]["model"], "claude-opus-5-5");
    assert_eq!(stats["threads"][0]["title"], THREAD_TITLE);
    assert_eq!(stats["tools"][0]["name"], "Read");
    assert_eq!(stats["errors"][0]["thread_title"], THREAD_TITLE);
    let tokens: i64 = buckets
        .iter()
        .filter_map(|bucket| bucket["tokens"]["claude/claude-opus-5-5"].as_i64())
        .sum();
    assert_eq!(tokens, 2_200);

    let hour = app
        .get("/boxes/lena-kitchen-7/stats?range=1h")
        .with_cookies_from(&lena)
        .await;
    hour.assert_inertia()
        .equals("range", "1h")
        .equals("step_seconds", 60)
        .etc();
    assert_eq!(stats_of(&hour)["buckets"].as_array().map(Vec::len), Some(60));
    let unknown = app
        .get("/boxes/lena-kitchen-7/stats?range=2y")
        .with_cookies_from(&lena)
        .await;
    unknown.assert_inertia().equals("range", "24h").etc();

    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn who_sees_a_box_sees_its_statistics_and_nobody_else_does(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let ada = sign_in(&app, &ada()).await;
    let carol = sign_in(&app, &carol()).await;
    launched_box("lena", "kitchen", 7).await?;

    for (person, status) in [(&lena, 200), (&ada, 200), (&carol, 404)] {
        app.get("/boxes/lena-kitchen-7/stats")
            .with_cookies_from(person)
            .await
            .assert_status(status);
    }
    app.get("/boxes/lena-kitchen-7/stats").await.assert_status(302);
    app.get("/boxes/nobody-kitchen-1/stats")
        .with_cookies_from(&lena)
        .await
        .assert_status(404);
    let reader = app.get("/boxes/lena-kitchen-7/stats").with_cookies_from(&ada).await;
    reader.assert_inertia().equals("reach", false).etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_is_its_launchers_alone_is_hidden_from_a_reader(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let ada = sign_in(&app, &ada()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    box_github::note_asked(&record, &Siblings::of(&["studio"]).unwrap()).await?;

    app.get("/boxes/lena-kitchen-7/stats")
        .with_cookies_from(&lena)
        .await
        .assert_status(200);
    app.get("/boxes/lena-kitchen-7/stats")
        .with_cookies_from(&ada)
        .await
        .assert_status(404);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_deleted_box_is_read_through_its_archive_and_a_reused_name_is_another_box(
    app: Application,
) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let ada = sign_in(&app, &ada()).await;
    let carol = sign_in(&app, &carol()).await;
    app.freeze_second();
    let (old, _) = launched_box("lena", "kitchen", 7).await?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    update!(archive { box_id: old.id }).await?;
    seed(old.id, 2).await?;
    old.clone().delete().await?;

    let gone = app.get("/boxes/lena-kitchen-7/stats").with_cookies_from(&lena).await;
    gone.assert_ok()
        .assert_inertia()
        .component("Boxes/Stats")
        .equals("state", "deleted")
        .equals("archive", archive.id)
        .equals("box_id", format!("B-{}", old.id))
        .equals("reach", false)
        .etc();
    assert_eq!(stats_of(&gone)["totals"]["tool_calls"], 16);
    app.get("/boxes/lena-kitchen-7/stats")
        .with_cookies_from(&ada)
        .await
        .assert_status(200);
    app.get("/boxes/lena-kitchen-7/stats")
        .with_cookies_from(&carol)
        .await
        .assert_status(404);

    let (new, _) = launched_box("lena", "kitchen", 7).await?;
    seed(new.id, 1).await?;
    let live = app.get("/boxes/lena-kitchen-7/stats").with_cookies_from(&lena).await;
    live.assert_inertia()
        .equals("state", "live")
        .equals("box_id", format!("B-{}", new.id))
        .etc();
    assert_eq!(stats_of(&live)["totals"]["tool_calls"], 8);
    let through = app
        .get(format!("/boxes/lena-kitchen-7/stats?range=30d&archive={}", archive.id))
        .with_cookies_from(&lena)
        .await;
    through
        .assert_inertia()
        .equals("state", "deleted")
        .equals("range", "30d")
        .equals("archive", archive.id)
        .etc();
    assert_eq!(stats_of(&through)["totals"]["tool_calls"], 16);
    app.get(format!("/boxes/lena-kitchen-9/stats?archive={}", archive.id))
        .with_cookies_from(&lena)
        .await
        .assert_status(404);
    app.get(format!("/boxes/lena-kitchen-7/stats?archive={}", archive.id))
        .with_cookies_from(&carol)
        .await
        .assert_status(404);
    app.get("/boxes/lena-kitchen-7/stats?archive=999")
        .with_cookies_from(&lena)
        .await
        .assert_status(404);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_page_across_boxes_lists_what_the_person_sees_with_samples(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let ada = sign_in(&app, &ada()).await;
    let bob = sign_in(&app, &bob()).await;
    let carol = sign_in(&app, &carol()).await;
    app.freeze_second();
    let (seven, _) = launched_box("lena", "kitchen", 7).await?;
    let (nine, _) = launched_box("lena", "kitchen", 9).await?;
    let (other, _) = launched_box("bob", "other", 1).await?;
    let (old, _) = launched_box("lena", "kitchen", 8).await?;
    let mut archive = deleted_archive("lena", "kitchen", 8).await?;
    update!(archive { box_id: old.id }).await?;
    old.clone().delete().await?;
    seed(seven.id, 2).await?;
    seed(other.id, 1).await?;
    seed(archive.box_id.unwrap_or(old.id), 1).await?;
    let processes = process::fake().prevent_stray_processes();
    assert_ne!(nine.id, seven.id);

    let mine = app.get("/stats").with_cookies_from(&lena).await;
    mine.assert_ok()
        .assert_inertia()
        .component("Stats/Index")
        .equals("everyone", false)
        .etc();
    assert_eq!(sorted(machines(&mine)), ["lena-kitchen-7", "lena-kitchen-8"]);
    let live = row_of(&mine, "lena-kitchen-7");
    assert_eq!(live["mine"], true);
    assert_eq!(live["state"], "live");
    assert_eq!(live["launcher"], "lena");
    assert_eq!(live["tokens"], 4_400);
    assert_eq!(live["io_bytes"], 12_000 + 1_200);
    assert_eq!(live["href"], "/boxes/lena-kitchen-7/stats?range=24h");
    let deleted = row_of(&mine, "lena-kitchen-8");
    assert_eq!(deleted["state"], "deleted");
    assert_eq!(
        deleted["href"],
        format!("/boxes/lena-kitchen-8/stats?range=24h&archive={}", archive.id)
    );
    let totals = mine.assert_inertia().prop("models").unwrap().clone();
    assert_eq!(totals[0]["input_tokens"], 6_000);
    assert_eq!(mine.assert_inertia().prop("agents").unwrap()[0]["agent"], "claude");

    assert_eq!(
        sorted(machines(&app.get("/stats").with_cookies_from(&ada).await)),
        ["lena-kitchen-7", "lena-kitchen-8"]
    );
    assert_eq!(
        machines(&app.get("/stats").with_cookies_from(&bob).await),
        ["bob-other-1"]
    );
    assert!(machines(&app.get("/stats").with_cookies_from(&carol).await).is_empty());
    app.get("/stats?range=7d")
        .with_cookies_from(&lena)
        .await
        .assert_inertia()
        .equals("range", "7d")
        .etc();
    processes.assert_nothing_ran();

    Ok(())
}

/// Ada administers the Kitchen and reads `moyn-dev/kitchen` only. Her own Box, a Box of lena in
/// the repository she reads, a shared Box of bob in one she does not, a deleted shared Box of bob
/// and a launcher-alone Box of bob each have samples.
#[laravel::test(app = admin_app)]
async fn a_kitchen_admin_gets_rows_for_what_they_may_see_and_the_shared_rest_only_in_the_totals(
    app: Application,
) -> laravel::Result<()> {
    let ada = sign_in(&app, &ada()).await;
    sign_in(&app, &lena()).await;
    sign_in(&app, &bob()).await;
    app.freeze_second();
    let (own, _) = launched_box("ada", "kitchen", 7).await?;
    let (lenas, _) = launched_box("lena", "kitchen", 9).await?;
    let (shared, _) = launched_box("bob", "other", 1).await?;
    let (alone, _) = launched_box("bob", "other", 2).await?;
    box_github::note_asked(&alone, &Siblings::of(&["studio"]).unwrap()).await?;
    let (gone, _) = launched_box("bob", "other", 3).await?;
    let mut archive = deleted_archive("bob", "other", 3).await?;
    update!(archive { box_id: gone.id }).await?;
    gone.clone().delete().await?;
    seed(own.id, 1).await?;
    seed(lenas.id, 1).await?;
    seed(shared.id, 2).await?;
    seed(alone.id, 8).await?;
    seed(gone.id, 4).await?;

    let page = app.get("/stats").with_cookies_from(&ada).await;

    page.assert_inertia().equals("everyone", true).equals("others", 2).etc();
    assert_eq!(sorted(machines(&page)), ["ada-kitchen-7", "lena-kitchen-9"]);
    let tokens = |page: &TestResponse| {
        page.assert_inertia()
            .prop("models")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .map(|model| model["input_tokens"].as_i64().unwrap_or_default())
                    .sum::<i64>()
            })
    };
    // A seed with scale `n` counts `n * 2000` input tokens and `n * 8` tool calls: own 1, lena's 1,
    // bob's shared 2 and deleted 4. His launcher-alone Box (8) is in no total.
    assert_eq!(tokens(&page), Some((1 + 1 + 2 + 4) * 2_000));
    let agents = page.assert_inertia().prop("agents").unwrap().clone();
    assert_eq!(agents[0]["tool_calls"], (1 + 1 + 2 + 4) * 8);
    let props = serde_json::to_string(page.assert_inertia().prop("boxes").unwrap()).unwrap();
    assert!(!props.contains("bob-other"), "{props}");

    let mine = sign_in(&app, &lena()).await;
    let lena_page = app.get("/stats").with_cookies_from(&mine).await;
    lena_page.assert_inertia().equals("others", 0).etc();

    Ok(())
}

const SECRET: &str = "correct horse battery staple";

/// A thread's title holds a value the Kitchen knows, and the script's tool entries carry an
/// `input` that the Kitchen never reads: neither reaches a stored row or the page's props.
#[laravel::test(app = simulated_app)]
async fn a_secret_in_a_thread_title_and_a_tool_input_reach_no_row_and_no_prop(app: Application) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    let user = user("lena").await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("DEPLOY_PHRASE").unwrap(),
        SECRET,
        &user,
    )
    .await?;
    let instance = serde_json::json!([{
        "name": record.machine, "state": "running", "cpuUsageNs": 0, "cpuAllowanceNs": 1_000_000_000_i64,
        "memoryUsageBytes": 1, "memoryPeakBytes": 1, "memoryLimitBytes": 2,
    }]);
    // Within the page's range whatever day the test runs.
    let last_at = (laravel::now() - 1.minutes()).to_string();
    let printed = serde_json::json!({
        "agents": {"claude": {"input": 10, "output": 1}},
        "models": {"claude": {"claude-opus-5-5": {"input": 10, "output": 1, "cached": 0}}},
        "tool_calls": 1, "tool_errors": 1, "prompts": 1, "last_prompt": null, "last_tool": null,
        "threads": {"t-1": {"title": format!("Deploy with {SECRET} and ghp_0123456789abcdefghijABCDEFGHIJ"), "agent": "claudeAgent",
            "tool_calls": 1, "tool_errors": 1, "prompts": 1, "last_at": last_at, "input": SECRET}},
        "tools": {"Bash": {"calls": 1, "errors": 1, "input": SECRET}},
        "errors": [{"at": last_at, "tool": "Bash", "thread": "t-1", "input": SECRET}],
    });
    let processes = process::fake()
        .with("sc stats --project boxes --json", instance.to_string())
        .with("sc connect -q */lena-kitchen-7 -- *python3 -*", printed.to_string())
        .prevent_stray_processes();

    app::actions::box_usage::sample().await?;
    let ran = processes.ran().len();

    let activity = app::models::BoxActivitySample::all().await?;
    assert_eq!(activity.len(), 1);
    let stored = format!(
        "{:?} {:?} {:?} {}",
        activity[0].threads, activity[0].tools, activity[0].errors, activity[0].models
    );
    assert!(!stored.contains(SECRET), "{stored}");
    assert!(!stored.contains("ghp_"), "{stored}");
    assert!(stored.contains("Deploy with [secret] and [secret]"), "{stored}");
    let page = app.get("/boxes/lena-kitchen-7/stats").with_cookies_from(&lena).await;
    let props = serde_json::to_string(page.assert_inertia().prop("stats").expect("stats")).unwrap();
    assert!(props.contains("Deploy with [secret] and [secret]"), "{props}");
    assert!(
        !props.contains(SECRET) && !props.contains("ghp_") && !props.contains("\"input\":\"c"),
        "{props}"
    );
    assert_eq!(processes.ran().len(), ran, "the page ran no sc");

    Ok(())
}

#[laravel::test(app = ninety_day_app)]
async fn an_expired_archive_takes_its_boxs_samples_with_it(app: Application) -> laravel::Result<()> {
    sign_in(&app, &lena()).await;
    let (old, _) = launched_box("lena", "kitchen", 7).await?;
    let (kept, _) = launched_box("lena", "kitchen", 9).await?;
    let mut archive = deleted_archive("lena", "kitchen", 7).await?;
    let long_ago = laravel::time::Timestamp::from(laravel::now()) - laravel::time::SignedDuration::from_hours(24 * 400);
    update!(archive {
        box_id: old.id,
        deleted_at: long_ago
    })
    .await?;
    seed(old.id, 1).await?;
    seed(kept.id, 1).await?;

    app::actions::archives::expire().await?;

    let left: Vec<u64> = app::models::BoxUsageSample::query()
        .pluck(app::models::BoxUsageSample::box_id)
        .await?
        .into_iter()
        .flatten()
        .collect();
    assert!(left.iter().all(|id| *id == kept.id) && left.len() == 3, "{left:?}");
    assert_eq!(app::models::BoxActivitySample::all().await?.len(), 3);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_range_that_starts_after_the_last_change_still_shows_the_threads_tools_and_errors(
    app: Application,
) -> laravel::Result<()> {
    let lena = sign_in(&app, &lena()).await;
    let (record, _) = launched_box("lena", "kitchen", 7).await?;
    app.freeze_second();
    seed_unchanged(record.id).await?;

    let page = app
        .get("/boxes/lena-kitchen-7/stats?range=1h")
        .with_cookies_from(&lena)
        .await;

    let stats = stats_of(&page);
    assert_eq!(stats["threads"].as_array().map(Vec::len), Some(1), "{stats}");
    assert_eq!(stats["threads"][0]["title"], THREAD_TITLE);
    assert_eq!(stats["errors"][0]["thread_title"], THREAD_TITLE);
    assert_eq!(stats["totals"]["tool_calls"], 0);
    assert_eq!(stats["tools"], serde_json::json!([]));

    Ok(())
}
