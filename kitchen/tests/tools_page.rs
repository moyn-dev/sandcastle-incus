//! The Tools page (#576): each tool's newest release, the Box image's version and the versions on
//! the Boxes a person sees, the same through the page, `sc` and MCP. It reads what the Kitchen
//! keeps: no Box, no `sc`, and for a person's own Boxes no GitHub.

mod support;

use app::actions::attention::State as T3State;
use app::actions::box_changes::state::{BoxState, WaitingModel, WaitingProvider};
use app::actions::box_changes::{history, state, upstream};
use app::actions::launch::Siblings;
use app::actions::{box_github, box_images, jobs};
use app::models::{BoxRecord, ImageBuild, JobLine, LaunchOutcome};
use laravel::cache;
use laravel::http::client;
use laravel::process::{self, Invocation};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Value, json};
use support::cli::*;

/// The newest Codex GitHub lists, the one GPT-6.3 Astra needs.
const CODEX: &str = "0.177.3";
const T3: &str = "0.1.18";

/// Every upstream as the refresh finds it: Codex released, T3 on npm, Node with its date, and
/// gh's releases failing, the one lookup that fails.
async fn refresh_upstream() -> laravel::Result<()> {
    let _upstream = client::fake()
        .with(
            "api.github.com/repos/openai/codex/releases/latest",
            json!({"tag_name": format!("rust-v{CODEX}"), "name": "Codex", "html_url": format!("https://github.com/openai/codex/releases/tag/rust-v{CODEX}"),
                "published_at": "2026-12-20T10:00:00Z", "body": "<script>alert(1)</script>", "draft": false, "prerelease": false}),
        )
        .with(
            "api.github.com/repos/openai/codex/releases*",
            json!([{"tag_name": format!("rust-v{CODEX}"), "name": "Codex", "html_url": format!("https://github.com/openai/codex/releases/tag/rust-v{CODEX}"),
                "published_at": "2026-12-20T10:00:00Z", "body": "<script>alert(1)</script>", "draft": false, "prerelease": false}]),
        )
        .with("api.github.com/repos/cli/cli/releases*", 502)
        .with("api.github.com/repos/*/releases/latest", 404)
        .with("api.github.com/repos/*/releases*", json!([]))
        .with(
            "api.github.com/repos/t3dotgg/tstack/commits/main",
            json!({"sha": "1111111111111111111111111111111111111111"}),
        )
        .with("api.github.com/*", 404)
        .with("registry.npmjs.org/-/package/t3/dist-tags", json!({"latest": T3}))
        .with(
            "nodejs.org/dist/index.json",
            json!([{"version": "v25.0.0", "date": "2026-12-10"}, {"version": "v24.24.0", "date": "2026-12-01"}]),
        )
        .with("app-updates.agilebits.com/*", json!({"version": "2.44.0"}));
    upstream::refresh().await
}

fn box_state(codex: &str, t3_running: &str, waiting: Vec<WaitingModel>) -> BoxState {
    BoxState {
        tools: Some(
            [
                ("codex".to_owned(), codex.to_owned()),
                ("npm:t3".to_owned(), T3.to_owned()),
            ]
            .into(),
        ),
        t3_running: Some(t3_running.into()),
        t3_agents: Some(Default::default()),
        waiting_models: Some(vec![WaitingProvider {
            provider: "codex".into(),
            version: Some(codex.into()),
            checked_at: Some("2026-12-24T14:37:19.771Z".into()),
            models: waiting,
        }]),
        ..BoxState::default()
    }
}

fn astra() -> WaitingModel {
    WaitingModel {
        slug: "gpt-6.3-astra".into(),
        name: "GPT-6.3 Astra".into(),
        min_version: CODEX.into(),
    }
}

async fn stopped(record: &BoxRecord) -> laravel::Result<()> {
    cache::store("database")?
        .put(
            &format!("t3:snapshot:{}:{}", record.id, record.launched_at),
            &T3State::Stopped,
            SignedDuration::from_secs(60),
        )
        .await
}

/// What `sc ls` last answered, kept as the `t3-attention` tick keeps it.
async fn keep_listing(running: &[&str], stopped: &[&str]) {
    let entries: Vec<Value> = running
        .iter()
        .map(|name| json!({"name": name, "kind": "machine", "state": "running", "privateIP": "10.0.0.5"}))
        .chain(
            stopped
                .iter()
                .map(|name| json!({"name": name, "kind": "machine", "state": "stopped"})),
        )
        .collect();
    let listing = json!({"listings": [{"path": PROJECT, "level": "project", "entries": entries}]});
    let _sc = process::fake()
        .with("sc ls --json *", listing.to_string())
        .prevent_stray_processes();
    let _ = app::actions::sc::machines().await;
}

/// ada's four Boxes: current, outdated (with a model that waits), stopped and never reported.
async fn adas_boxes() -> laravel::Result<()> {
    let (current, _) = launched_box("ada", "kitchen", 1).await?;
    state::keep(&current, &box_state(CODEX, T3, Vec::new())).await?;
    let (outdated, _) = launched_box("ada", "kitchen", 2).await?;
    state::keep(&outdated, &box_state("0.174.0", "0.1.17", vec![astra()])).await?;
    let (stopped_box, _) = launched_box("ada", "kitchen", 3).await?;
    state::keep(&stopped_box, &box_state("0.174.0", T3, Vec::new())).await?;
    stopped(&stopped_box).await?;
    launched_box("ada", "kitchen", 4).await?;
    keep_listing(&["ada-kitchen-1", "ada-kitchen-2", "ada-kitchen-4"], &["ada-kitchen-3"]).await;
    Ok(())
}

fn tool<'a>(overview: &'a Value, key: &str) -> &'a Value {
    overview["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["key"] == key)
        .unwrap_or_else(|| panic!("no tool {key} in {overview:#}"))
}

fn shown<'a>(overview: &'a Value, machine: &str) -> &'a Value {
    overview["boxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["machine"] == machine)
        .unwrap_or_else(|| panic!("no Box {machine}"))
}

fn cell<'a>(overview: &'a Value, machine: &str, key: &str) -> &'a Value {
    let at = overview["tools"]
        .as_array()
        .unwrap()
        .iter()
        .position(|tool| tool["key"] == key)
        .unwrap();
    &shown(overview, machine)["cells"][at]
}

fn machines(overview: &Value) -> Vec<&str> {
    overview["boxes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["machine"].as_str().unwrap())
        .collect()
}

fn props(page: &TestResponse) -> Value {
    page.assert_ok();
    let inertia = page.assert_inertia();
    let page = inertia.component("Tools/Index");
    let keys = [
        "scope",
        "tools",
        "boxes",
        "waiting",
        "failed_updates",
        "image",
        "image_history",
        "upstream",
        "failures",
        "states_as_of",
    ];
    Value::Object(
        keys.iter()
            .map(|key| ((*key).to_owned(), page.prop(key).cloned().unwrap_or(Value::Null)))
            .collect(),
    )
}

#[laravel::test(app = simulated_app)]
async fn the_page_shows_each_box_s_versions_against_the_newest_and_asks_no_box_and_no_github(
    app: Application,
) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    refresh_upstream().await?;
    adas_boxes().await?;
    let processes = process::fake().prevent_stray_processes();
    let _no_github = client::fake().prevent_stray_requests();

    let page = app.get("/tools").with_cookies_from(&browser).await;
    let overview = props(&page);
    processes.assert_nothing_ran();

    assert_eq!(overview["scope"], "mine");
    let codex = tool(&overview, "codex");
    assert_eq!(codex["label"], "Codex");
    assert_eq!(codex["newest"]["version"], CODEX);
    assert_eq!(codex["newest"]["date"], "2026-12-20T10:00:00Z");
    assert_eq!(codex["newest"]["date_kind"], "released");
    assert_eq!(codex["lookup"]["source"], "GitHub releases of openai/codex");
    assert!(codex["lookup"]["answered_at"].is_string());
    assert_eq!(codex["lookup"]["error"], Value::Null);
    assert_eq!(
        codex["counts"],
        json!({
            "behind": 1,
            "up_to_date": 1,
            "last_known_behind": 1,
            "restart_t3": 0,
            "last_known_restart_t3": 0,
            "not_installed": 0,
            "last_known_not_installed": 0,
            "off": 0,
            "unknown": 1,
            "absent": 0
        })
    );
    assert_eq!(codex["image"]["note"], "the Box image was not read yet");
    let node = tool(&overview, "node");
    assert_eq!(node["newest"]["version"], "24.24.0", "inside mise.toml's line 24");
    assert_eq!(node["newest"]["date"], "2026-12-01");
    let t3 = tool(&overview, "npm:t3");
    assert_eq!(t3["newest"]["date_kind"], "found");
    assert_eq!(t3["lookup"]["source"], "npm registry (t3)");

    assert_eq!(cell(&overview, "ada-kitchen-1", "codex")["status"], "up_to_date");
    // A Box launched before herdr was in the Box image: a relaunch installs it, so it is no "up to date".
    let herdr = cell(&overview, "ada-kitchen-2", "aqua:herdrdev/herdr");
    assert_eq!(herdr["status"], "not_installed", "{herdr:#}");
    assert_eq!(herdr["version"], Value::Null);
    assert!(shown(&overview, "ada-kitchen-2")["not_installed"].as_u64().unwrap() >= 1);
    assert!(
        tool(&overview, "aqua:herdrdev/herdr")["counts"]["not_installed"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert_eq!(tool(&overview, "aqua:herdrdev/herdr")["counts"]["up_to_date"], 0);
    assert_eq!(cell(&overview, "ada-kitchen-2", "codex")["status"], "behind");
    assert_eq!(cell(&overview, "ada-kitchen-2", "codex")["version"], "0.174.0");
    let outdated_t3 = cell(&overview, "ada-kitchen-2", "npm:t3");
    assert_eq!(
        outdated_t3["status"], "restart_t3",
        "the newest T3 is installed, and the one that runs is older"
    );
    assert_eq!(t3["counts"]["restart_t3"], 1);
    assert_eq!(t3["counts"]["behind"], 0, "a relaunch would install nothing new");
    assert_eq!(shown(&overview, "ada-kitchen-2")["restart_t3"], 1);
    assert_eq!(outdated_t3["version"], T3);
    assert_eq!(outdated_t3["runs"], "0.1.17");
    assert_eq!(shown(&overview, "ada-kitchen-2")["t3"]["update"], T3);
    assert_eq!(shown(&overview, "ada-kitchen-2")["state"], "running");
    assert_eq!(shown(&overview, "ada-kitchen-2")["known"]["state"], "current");
    let stopped_box = shown(&overview, "ada-kitchen-3");
    assert_eq!(stopped_box["known"]["state"], "last_known");
    assert_eq!(stopped_box["known"]["why"], "The Box is stopped.");
    assert_eq!(stopped_box["state"], "stopped");
    let never = shown(&overview, "ada-kitchen-4");
    assert_eq!(never["known"]["state"], "unknown");
    assert_eq!(never["waiting_models"], Value::Null);
    assert_eq!(cell(&overview, "ada-kitchen-4", "codex")["status"], "unknown");
    assert_eq!(never["can_reach"], true);
    assert!(never["target"]["path"].is_string(), "the relaunch posts there");

    assert_eq!(
        overview["waiting"],
        json!([{"box_id": shown(&overview, "ada-kitchen-2")["id"], "machine": "ada-kitchen-2", "provider": "codex",
            "slug": "gpt-6.3-astra", "model": "GPT-6.3 Astra", "needs": CODEX, "has": "0.174.0", "installed": "0.174.0",
            "checked_at": "2026-12-24T14:37:19.771Z", "installed_suffices": false}])
    );
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_failed_lookup_is_named_on_its_own_tool_alone_and_in_the_failures(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    refresh_upstream().await?;
    let _processes = process::fake().prevent_stray_processes();

    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);

    let gh = tool(&overview, "gh");
    assert_eq!(gh["lookup"]["source"], "GitHub releases of cli/cli");
    let error = gh["lookup"]["error"].as_str().unwrap();
    assert!(error.contains("HTTP 502"), "{error}");
    assert!(
        !error.contains("cli/cli"),
        "the source is named once, by `source`: {error}"
    );
    assert_eq!(gh["lookup"]["answered_at"], Value::Null, "it never answered");
    assert!(gh["lookup"]["checked_at"].is_string());
    assert_eq!(
        gh["newest"]["unknown_why"], "the release lookup failed",
        "the reason is the lookup's, said once"
    );
    let failing: Vec<&str> = overview["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| !tool["lookup"]["error"].is_null())
        .map(|tool| tool["key"].as_str().unwrap())
        .collect();
    assert_eq!(failing, ["gh"]);
    assert_eq!(
        overview["failures"]
            .as_array()
            .unwrap()
            .iter()
            .map(|failed| failed["source"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["GitHub releases of cli/cli"]
    );
    assert!(
        overview["upstream"]["error"].as_str().unwrap().contains("HTTP 502"),
        "the refresh's own words"
    );
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn an_entry_cached_before_answered_at_still_reads(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    let old = json!({"etag": "\"e\"", "checked_at": "2026-12-23T10:00:00Z", "error": null, "items": [
        {"tag": "rust-v0.180.0", "version": "0.180.0", "name": null, "url": "https://github.com/openai/codex/releases/tag/rust-v0.180.0",
         "published_at": null, "notes": ""}]});
    cache::store("database")?
        .put(
            "upstream:releases-brief:openai/codex",
            &old,
            SignedDuration::from_secs(3600),
        )
        .await?;
    let _processes = process::fake().prevent_stray_processes();

    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);

    let codex = tool(&overview, "codex");
    assert_eq!(codex["newest"]["version"], "0.180.0");
    assert_eq!(codex["newest"]["date"], Value::Null);
    assert_eq!(codex["lookup"]["checked_at"], "2026-12-23T10:00:00Z");
    assert_eq!(codex["lookup"]["answered_at"], Value::Null);
    Ok(())
}

/// The case seen live at 14:30 UTC: one request of a later refresh fails. The page keeps the
/// newest version it knew, says which lookup failed and how old its last answer is, and the
/// other tools' lookups say nothing failed.
#[laravel::test(app = simulated_app)]
async fn a_github_outage_leaves_the_page_working_with_the_age_of_its_answer(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    let start = Timestamp::from(laravel::now());
    refresh_upstream().await?;
    app.travel_to(start + 30.minutes());
    {
        let _outage = client::fake()
            .with("api.github.com/repos/openai/codex/releases*", 504)
            .with("api.github.com/repos/cli/cli/releases*", 502)
            .with("api.github.com/repos/*/releases/latest", 404)
            .with("api.github.com/repos/*/releases*", json!([]))
            .with(
                "api.github.com/repos/t3dotgg/tstack/commits/main",
                json!({"sha": "1111111111111111111111111111111111111111"}),
            )
            .with("api.github.com/*", 404)
            .with("registry.npmjs.org/-/package/t3/dist-tags", json!({"latest": T3}))
            .with(
                "nodejs.org/dist/index.json",
                json!([{"version": "v24.24.0", "date": "2026-12-01"}]),
            )
            .with("app-updates.agilebits.com/*", json!({"version": "2.44.0"}));
        upstream::refresh().await?;
    }
    let _processes = process::fake().prevent_stray_processes();
    let _no_github = client::fake().prevent_stray_requests();

    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);

    let codex = tool(&overview, "codex");
    assert_eq!(codex["newest"]["version"], CODEX, "the version known before stays");
    assert_eq!(
        codex["lookup"]["error"], "answered HTTP 504",
        "both asks failed alike: the reason once, the source only in `source`"
    );
    let answered: Timestamp = codex["lookup"]["answered_at"].as_str().unwrap().parse().unwrap();
    let checked: Timestamp = codex["lookup"]["checked_at"].as_str().unwrap().parse().unwrap();
    assert!(answered < start + 1.minute(), "the last answer is the first refresh's");
    assert!(checked >= start + 30.minutes(), "the failed ask is the second's");
    assert_eq!(tool(&overview, "npm:t3")["lookup"]["error"], Value::Null);
    let failed: Vec<&str> = overview["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|failed| failed["source"].as_str().unwrap())
        .collect();
    assert_eq!(
        failed,
        ["GitHub releases of cli/cli", "GitHub releases of openai/codex"]
    );
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_model_whose_codex_is_installed_waits_only_for_t3_to_start_again(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    refresh_upstream().await?;
    let (record, _) = launched_box("ada", "kitchen", 1).await?;
    let mut state = box_state(CODEX, T3, vec![astra()]);
    state.waiting_models.as_mut().unwrap()[0].version = Some("0.174.0".into());
    state::keep(&record, &state).await?;
    keep_listing(&["ada-kitchen-1"], &[]).await;
    let _processes = process::fake().prevent_stray_processes();

    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);

    let waiting = &overview["waiting"][0];
    assert_eq!(waiting["needs"], CODEX);
    assert_eq!(waiting["has"], "0.174.0", "what T3 found when it last checked");
    assert_eq!(waiting["installed"], CODEX);
    assert_eq!(waiting["installed_suffices"], true);
    Ok(())
}

async fn asked_for_a_sibling(record: &BoxRecord) -> laravel::Result<()> {
    let job = app::actions::box_list::launch_job(record).await?.unwrap();
    jobs::keep_for_launcher(&job).await?;
    box_github::note_asked(record, &Siblings::of(&["studio"]).unwrap()).await
}

#[laravel::test(app = simulated_app)]
async fn others_boxes_come_only_with_others_and_a_launcher_alone_box_never_counts(
    app: Application,
) -> laravel::Result<()> {
    sign_in(&app, &Person::new("bob").writes("moyn-dev/kitchen")).await;
    let ada = Person::new("ada").reads("moyn-dev/kitchen");
    let browser = sign_in(&app, &ada).await;
    let cli = cli_token(&app, &ada).await;
    refresh_upstream().await?;
    adas_boxes().await?;
    let (shared, _) = launched_box("bob", "kitchen", 20).await?;
    state::keep(&shared, &box_state("0.170.0", T3, vec![astra()])).await?;
    let (alone, _) = launched_box("bob", "kitchen", 21).await?;
    state::keep(&alone, &box_state("0.170.0", T3, vec![astra()])).await?;
    asked_for_a_sibling(&alone).await?;
    let _processes = process::fake().prevent_stray_processes();

    let mine = props(&app.get("/tools").with_cookies_from(&browser).await);
    assert_eq!(
        machines(&mine),
        ["ada-kitchen-4", "ada-kitchen-3", "ada-kitchen-2", "ada-kitchen-1"]
    );
    assert_eq!(tool(&mine, "codex")["counts"]["behind"], 1, "others are not counted");
    assert_eq!(mine["waiting"].as_array().unwrap().len(), 1);

    let others = app.get("/tools?boxes=others").with_cookies_from(&browser).await;
    others.assert_ok();
    others.assert_dont_see("bob-kitchen-21");
    let others = props(&others);
    assert_eq!(others["scope"], "others");
    assert!(machines(&others).contains(&"bob-kitchen-20"));
    assert_eq!(machines(&others).len(), 5);
    assert_eq!(tool(&others, "codex")["counts"]["behind"], 2);
    assert_eq!(shown(&others, "bob-kitchen-20")["can_reach"], false, "ada only reads");
    assert_eq!(shown(&others, "bob-kitchen-20")["mine"], false);
    assert_eq!(others["waiting"].as_array().unwrap().len(), 2);

    let api = get(&app, &cli, "/api/cli/tools?boxes=others").await;
    api.assert_ok();
    api.assert_dont_see("bob-kitchen-21");
    assert_eq!(machines(&api.json()), machines(&others));

    drop_grant(&cli).await?;
    get(&app, &cli, "/api/cli/tools?boxes=others").await.assert_status(428);
    get(&app, &cli, "/api/cli/tools").await.assert_ok();
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_page_sc_and_mcp_answer_the_same(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada", "ada", "ada"]);
    let ada = Person::new("ada");
    let browser = sign_in(&app, &ada).await;
    app::actions::jot::set(&user("ada").await?, "box-test-bearer")
        .await?
        .unwrap();
    let token = cli_token(&app, &ada).await;
    adas_boxes().await?;
    let _processes = process::fake().prevent_stray_processes();

    let web = props(&app.get("/tools").with_cookies_from(&browser).await);
    let cli = get(&app, &token, "/api/cli/tools").await.assert_ok().json();
    let mcp = post(
        &app,
        "mcp-test-bearer",
        "/mcp",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tool_versions","arguments":{}}}),
    )
    .await
    .assert_ok()
    .json();
    let mcp = &mcp["result"]["structuredContent"];
    for key in [
        "scope",
        "tools",
        "boxes",
        "waiting",
        "failed_updates",
        "image",
        "image_history",
        "upstream",
        "failures",
    ] {
        assert_eq!(cli[key], web[key], "{key}");
        assert_eq!(mcp[key], web[key], "{key}");
    }
    Ok(())
}

fn images_sc(aliases: Value, images: Value) -> process::ProcessFake {
    process::fake()
        .with("sc image alias list *", move |_: &Invocation| {
            process::result().output(aliases.to_string())
        })
        .with("sc image list --all *", move |_: &Invocation| {
            process::result().output(images.to_string())
        })
        .prevent_stray_processes()
}

#[laravel::test(app = simulated_app)]
async fn the_box_image_s_versions_are_read_from_its_build_alias_by_fingerprint(
    app: Application,
) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (new, old) = ("a".repeat(64), "b".repeat(64));
    {
        let sc = images_sc(
            json!([
                {"name": "kitchen-box-latest", "fingerprint": new, "description": "The Box image Launches start from"},
                {"name": "kitchen-box-20261224-100000", "fingerprint": new,
                 "description": format!("kitchen-box-image tools=codex@0.174.0,npm:t3@{T3}")},
                {"name": "kitchen-box-20261201-100000", "fingerprint": old, "description": ""},
                {"name": "kitchen-repo-acme-foo", "fingerprint": "c".repeat(64), "description": "kitchen-repo-image repository=1"}
            ]),
            json!([
                {"name": "kitchen-box-latest", "fingerprint": new, "createdAt": "2026-12-24T10:05:00Z", "description": ""},
                {"name": "kitchen-box-20261201-100000", "fingerprint": old, "createdAt": "2026-12-01T10:05:00Z", "description": ""}
            ]),
        );
        assert_eq!(box_images::refresh().await?, 2);
        sc.assert_ran("sc image alias list --project boxes --json");
    }
    let processes = process::fake().prevent_stray_processes();
    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);
    processes.assert_nothing_ran();
    assert_eq!(overview["image"]["alias"], "kitchen-box-latest");
    assert_eq!(overview["image"]["build"], "kitchen-box-20261224-100000");
    assert_eq!(overview["image"]["built_at"], "2026-12-24T10:05:00Z");
    assert_eq!(tool(&overview, "codex")["image"]["version"], "0.174.0");
    assert_eq!(tool(&overview, "node")["image"]["note"], "not in this build");
    assert!(overview["image"]["read_at"].is_string());
    drop(processes);

    // Promote moves kitchen-box-latest to the older build, from before the description, and the
    // newer build is removed.
    {
        let _sc = images_sc(
            json!([
                {"name": "kitchen-box-latest", "fingerprint": old, "description": "The Box image Launches start from"},
                {"name": "kitchen-box-20261201-100000", "fingerprint": old, "description": ""}
            ]),
            json!([{"name": "kitchen-box-latest", "fingerprint": old, "createdAt": "2026-12-01T10:05:00Z", "description": ""}]),
        );
        box_images::refresh().await?;
    }
    let builds = ImageBuild::query().get().await?;
    assert_eq!(builds.len(), 2, "a removed build stays");
    assert!(builds.iter().find(|b| b.fingerprint == new).unwrap().gone_at.is_some());
    assert!(builds.iter().find(|b| b.fingerprint == old).unwrap().gone_at.is_none());
    let _none = process::fake().prevent_stray_processes();
    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);
    assert_eq!(overview["image"]["build"], "kitchen-box-20261201-100000");
    assert_eq!(tool(&overview, "codex")["image"]["note"], "not recorded for this build");
    drop(_none);

    let read_at = overview["image"]["read_at"].clone();
    {
        let _failing = process::fake()
            .with(
                "sc image alias list *",
                process::result().exit_code(1).error_output("no remote"),
            )
            .prevent_stray_processes();
        assert!(box_images::refresh().await.is_err());
    }
    let _none = process::fake().prevent_stray_processes();
    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);
    assert_eq!(overview["image"]["read_at"], read_at, "the last read is kept");
    assert!(overview["image"]["failed_at"].is_string());
    assert!(overview["image"]["error"].as_str().unwrap().contains("image aliases"));
    assert_eq!(overview["image"]["build"], "kitchen-box-20261201-100000");
    Ok(())
}

/// Part 4: each build of the Box image and of the Repository images of the Boxes shown, newest
/// first, with what moved since the build before and the releases between; a build from before
/// versions were recorded says so, and another repository's image is not named.
#[laravel::test(app = simulated_app)]
async fn the_image_history_names_what_moved_between_builds_with_its_releases(app: Application) -> laravel::Result<()> {
    refresh_upstream().await?;
    let browser = sign_in(&app, &Person::new("ada")).await;
    let (mut record, _) = launched_box("ada", "kitchen", 1).await?;
    laravel::model::update!(record {
        github_repository_id: Some(77_u64)
    })
    .await?;
    keep_listing(&["ada-kitchen-1"], &[]).await;

    let (old_box, new_box) = ("b".repeat(64), "a".repeat(64));
    let (old_repo, new_repo, other) = ("d".repeat(64), "e".repeat(64), "f".repeat(64));
    let stable = format!("kitchen-repo-{ORG}-kitchen");
    let bake = |build: &str, codex: &str| {
        format!(
            "kitchen-repo-image repository=77 build={build} base={new_box} setup={} secrets={} siblings=- tools=codex@{codex},npm:t3@{T3}",
            "1".repeat(64),
            "2".repeat(64)
        )
    };
    let (old_build, new_build) = (format!("{stable}-20261220-100000"), format!("{stable}-20261224-100000"));
    let images = json!([
        {"name": "", "fingerprint": old_box, "createdAt": "2026-12-01T10:05:00Z", "description": ""},
        {"name": "", "fingerprint": new_box, "createdAt": "2026-12-24T10:05:00Z", "description": ""},
        {"name": "", "fingerprint": old_repo, "createdAt": "2026-12-20T10:05:00Z", "description": ""},
        {"name": "", "fingerprint": new_repo, "createdAt": "2026-12-24T11:05:00Z", "description": ""},
        {"name": "", "fingerprint": other, "createdAt": "2026-12-24T11:05:00Z", "description": ""}
    ]);
    let others = json!({"name": "kitchen-repo-acme-secret", "fingerprint": other,
        "description": format!("kitchen-repo-image repository=88 build=kitchen-repo-acme-secret-20261224-100000 base={new_box} setup={} secrets={} siblings=- tools=codex@0.1.0", "1".repeat(64), "2".repeat(64))});
    {
        let _sc = images_sc(
            json!([
                {"name": "kitchen-box-latest", "fingerprint": new_box, "description": ""},
                {"name": "kitchen-box-20261224-100000", "fingerprint": new_box, "description": "kitchen-box-image tools=codex@0.174.0"},
                {"name": "kitchen-box-20261201-100000", "fingerprint": old_box, "description": ""},
                {"name": stable, "fingerprint": old_repo, "description": bake(&old_build, "0.174.0")},
                {"name": old_build, "fingerprint": old_repo, "description": ""},
                others
            ]),
            images.clone(),
        );
        box_images::refresh().await?;
    }
    // The next bake moves the stable alias; the older build keeps the versions read while it was the newest.
    {
        let _sc = images_sc(
            json!([
                {"name": "kitchen-box-latest", "fingerprint": new_box, "description": ""},
                {"name": "kitchen-box-20261224-100000", "fingerprint": new_box, "description": "kitchen-box-image tools=codex@0.174.0"},
                {"name": "kitchen-box-20261201-100000", "fingerprint": old_box, "description": ""},
                {"name": stable, "fingerprint": new_repo, "description": bake(&new_build, CODEX)},
                {"name": old_build, "fingerprint": old_repo, "description": ""},
                {"name": new_build, "fingerprint": new_repo, "description": ""},
                others
            ]),
            images,
        );
        box_images::refresh().await?;
    }

    let processes = process::fake().prevent_stray_processes();
    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);
    processes.assert_nothing_ran();
    let history = &overview["image_history"];

    let box_image = history["box_image"].as_array().unwrap();
    assert_eq!(box_image.len(), 2);
    assert_eq!(box_image[0]["alias"], "kitchen-box-20261224-100000");
    assert_eq!(box_image[0]["in_use"], true);
    assert_eq!(box_image[0]["recorded"], true);
    assert_eq!(
        box_image[0]["since"],
        Value::Null,
        "the build before it recorded nothing"
    );
    assert_eq!(box_image[1]["recorded"], false);
    assert_eq!(box_image[1]["in_use"], false);

    let repositories = history["repositories"].as_array().unwrap();
    assert_eq!(
        repositories.len(),
        1,
        "another repository's image is not named: {repositories:?}"
    );
    assert_eq!(repositories[0]["repository"], format!("{ORG}/kitchen"));
    let builds = repositories[0]["builds"].as_array().unwrap();
    assert_eq!(builds.len(), 2);
    assert_eq!(builds[0]["alias"], new_build);
    assert_eq!(builds[0]["in_use"], true);
    assert_eq!(builds[0]["since"], old_build);
    let moves = builds[0]["moves"].as_array().unwrap();
    assert_eq!(moves.len(), 1, "only Codex moved: {moves:?}");
    assert_eq!(moves[0]["label"], "Codex");
    assert_eq!(moves[0]["from"], "0.174.0");
    assert_eq!(moves[0]["to"], CODEX);
    assert_eq!(moves[0]["releases"][0]["version"], CODEX);
    assert_eq!(
        moves[0]["releases"][0]["notes"], "<script>alert(1)</script>",
        "text, which React escapes"
    );
    assert_eq!(builds[1]["alias"], old_build);
    assert_eq!(builds[1]["in_use"], false);
    assert_eq!(builds[1]["recorded"], true, "kept from when it was the newest");
    assert!(!overview.to_string().contains("acme-secret"));
    Ok(())
}

/// Part 5: a tool a Launch tried to move and that stayed, named from the Launch's own `!!` lines,
/// of its last attempt alone, for a Launch that failed; a job's two attempts are one row.
#[laravel::test(app = simulated_app)]
async fn a_launch_s_failed_updates_are_named_with_why_and_what_the_box_kept(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &Person::new("ada")).await;
    refresh_upstream().await?;
    let (record, job) = launched_box("ada", "kitchen", 1).await?;
    state::keep(&record, &box_state("0.174.0", T3, vec![])).await?;
    let line = |text: &'static str| {
        let job_id = job.id;
        async move {
            laravel::model::create!(JobLine {
                job_id: job_id,
                job_phase_id: None::<u64>,
                text: text,
            })
            .await
        }
    };
    // A first attempt that failed: its line is not the second attempt's, which installed gh.
    let first = history::launch_begins(&job, false).await;
    line("!! gh: 2.84.0 did not install: error: download failed; keeps 2.83.0").await?;
    history::launch_ended(&job, first, LaunchOutcome::Failed).await;

    let second = history::launch_begins(&job, true).await;
    for text in [
        "== 4. box",
        "!! codex: 0.180.0 did not install: error: download failed; keeps 0.174.0",
        "!! the tool bundle 2026.12.20 did not install (above): mise installs the tools",
        "!! aqua:herdrdev/herdr: 0.5.1 does not answer --version; keeps none, it is not on this Box",
    ] {
        line(text).await?;
    }
    history::launch_ended(&job, second, LaunchOutcome::Failed).await;
    keep_listing(&["ada-kitchen-1"], &[]).await;
    let _processes = process::fake().prevent_stray_processes();

    let overview = props(&app.get("/tools").with_cookies_from(&browser).await);

    assert_eq!(
        overview["failed_updates"],
        json!([
            {"box_id": record_id(&record), "machine": "ada-kitchen-1", "label": "Codex", "tool": "codex",
             "wanted": "0.180.0", "why": "did not install: error: download failed", "keeps": "0.174.0",
             "job": job.id, "ended_at": overview["failed_updates"][0]["ended_at"]},
            {"box_id": record_id(&record), "machine": "ada-kitchen-1", "label": "herdr", "tool": "aqua:herdrdev/herdr",
             "wanted": "0.5.1", "why": "does not answer --version", "keeps": null,
             "job": job.id, "ended_at": overview["failed_updates"][1]["ended_at"]},
        ])
    );
    let history = app
        .get(format!("/boxes/{}/history", record.machine))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .json();
    assert_eq!(
        history["launches"].as_array().unwrap().len(),
        1,
        "one Launch, one row: {history}"
    );
    assert_eq!(history["launches"][0]["outcome"], "failed");
    assert_eq!(history["launches"][0]["update_t3"], true);
    assert_eq!(history["launches"][0]["failed_updates"][1]["keeps"], Value::Null);
    Ok(())
}

fn record_id(record: &BoxRecord) -> String {
    format!("B-{}", record.id)
}
