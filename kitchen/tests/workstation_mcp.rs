//! A Workstation's own MCP access (ADR-0009, decisions 2, 18 and 19, #612): its token, made in
//! Settings and shown once, and what the Workstation's agents may do with it.

mod support;

use std::sync::atomic::{AtomicU32, Ordering};

use app::actions::agent_sessions::index;
use app::actions::membership;
use app::actions::workstation_launch;
use app::actions::workstations::LinkChoice;
use app::http::handlers::mcp::McpTool;
use app::jobs::LaunchBox;
use app::models::{BoxRecord, Job, JobKind, JobState, LinkDraft, Workstation};
use laravel::db;
use laravel::db::sqlx::sqlite::SqliteConnectOptions;
use laravel::db::sqlx::{self, ConnectOptions};
use laravel::model::{create, update};
use laravel::queue;
use laravel::storage;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::Value;
use serde_json::json;
use support::cli::*;
use support::sessions::*;
use support::workstations::*;

fn bob() -> Person {
    Person::new("bob").writes("moyn-dev/kitchen")
}

async fn answers(app: &Application, token: &str) -> u16 {
    mcp(app, token, "ping", json!({})).await.status().as_u16()
}

#[laravel::test(app = simulated_app)]
async fn a_token_is_shown_once_and_never_in_settings(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;

    let page = app.get("/settings").with_cookies_from(&browser).await;
    page.assert_inertia()
        .component("Settings/Show")
        .equals("workstations.list.0.mcp.token_created_at", json!(null))
        .equals("workstations.list.0.mcp.launch", json!(true))
        .equals("workstations.list.0.mcp.box_limit", json!(5))
        .equals("most_boxes", json!(20));

    let token = mcp_token_of(&app, &browser, &workstation).await;
    assert!(token.starts_with("scwa_") && token.len() == 53, "{token}");
    let stored = Workstation::find(workstation.id).await?.unwrap();
    let hash = sha256(&token);
    assert_eq!(
        stored.mcp_token_hash.as_ref().map(|hash| hash.0.clone()),
        Some(hash.clone())
    );

    let page = app.get("/settings").with_cookies_from(&browser).await;
    page.assert_ok();
    let body = page.text();
    assert!(
        !body.contains(&token) && !body.contains(&hash),
        "the token or its hash is on the page"
    );
    page.assert_inertia()
        .equals("workstations.list.0.mcp.token_expired", json!(false))
        .equals("workstations.list.0.mcp.token_last_used_at", json!(null));

    assert_eq!(
        mcp(&app, &token, "ping", json!({})).await.assert_ok().json()["result"],
        json!({})
    );
    let init = mcp(&app, &token, "initialize", json!({ "protocolVersion": "2025-06-18" }))
        .await
        .assert_ok()
        .json();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(
        Workstation::find(workstation.id)
            .await?
            .unwrap()
            .mcp_token_last_used_at
            .is_some()
    );

    assert_eq!(
        answers(&app, &key).await,
        401,
        "the Workstation key is not the MCP token"
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_new_token_stops_the_old_one_and_removing_it_stops_it(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let (_, workstation) = workstation_of(&app, &browser, "auto").await;
    let first = mcp_token_of(&app, &browser, &workstation).await;
    assert_eq!(answers(&app, &first).await, 200);

    let second = mcp_token_of(&app, &browser, &workstation).await;
    assert_ne!(first, second);
    assert_eq!(answers(&app, &first).await, 401);
    assert_eq!(answers(&app, &second).await, 200);

    let path = format!("/settings/workstations/{}/mcp-token", workstation.workstation_id());
    app.delete(&path)
        .with_cookies_from(&browser)
        .await
        .assert_redirect_to("/settings");
    assert_eq!(answers(&app, &second).await, 401);
    let stored = Workstation::find(workstation.id).await?.unwrap();
    assert!(stored.mcp_token_hash.is_none() && stored.mcp_token_created_at.is_none());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn removing_the_workstation_or_cutting_its_person_off_stops_the_token(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let (_, removed) = workstation_of(&app, &browser, "auto").await;
    let (_, kept) = workstation_of(&app, &browser, "auto").await;
    let gone = mcp_token_of(&app, &browser, &removed).await;
    let other = mcp_token_of(&app, &browser, &kept).await;

    app.delete(format!("/settings/workstations/{}", removed.workstation_id()))
        .with_cookies_from(&browser)
        .await
        .assert_redirect_to("/settings");
    assert_eq!(answers(&app, &gone).await, 401);
    assert_eq!(answers(&app, &other).await, 200);

    membership::cut_off(&user("bob").await?).await?;
    assert_eq!(answers(&app, &other).await, 401);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_token_unused_for_ninety_days_stops_and_settings_says_so(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let (_, workstation) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &workstation).await;
    assert_eq!(answers(&app, &token).await, 200);

    app.travel(91.days());
    let browser = sign_in(&app, &bob()).await;
    assert_eq!(answers(&app, &token).await, 401);
    app.get("/settings")
        .with_cookies_from(&browser)
        .await
        .assert_inertia()
        .equals("workstations.list.0.mcp.token_expired", json!(true));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn only_the_person_makes_a_token_or_changes_launching(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;
    let ada = sign_in(&app, &Person::new("ada")).await;
    let id = workstation.workstation_id();

    app.post(format!("/settings/workstations/{id}/mcp-token"))
        .with_cookies_from(&ada)
        .header("accept", "application/json")
        .await
        .assert_not_found();
    app.put(format!("/settings/workstations/{id}/launching"))
        .with_cookies_from(&ada)
        .json(json!({ "launch": false, "box_limit": 3 }))
        .await
        .assert_not_found();
    ws_post(&app, &key, &format!("/settings/workstations/{id}/mcp-token"), json!({}))
        .await
        .assert_unauthorized();
    assert!(
        Workstation::find(workstation.id)
            .await?
            .unwrap()
            .mcp_token_hash
            .is_none()
    );

    for limit in [0, 21] {
        app.put(format!("/settings/workstations/{id}/launching"))
            .with_cookies_from(&browser)
            .header("accept", "application/json")
            .json(json!({ "launch": true, "box_limit": limit }))
            .await
            .assert_unprocessable();
    }
    app.put(format!("/settings/workstations/{id}/launching"))
        .with_cookies_from(&browser)
        .json(json!({ "launch": false, "box_limit": 3 }))
        .await
        .assert_redirect_to("/settings");
    let stored = Workstation::find(workstation.id).await?.unwrap();
    assert!(!stored.mcp_launch);
    assert_eq!(stored.box_limit, 3);

    Ok(())
}

/// The routes of `src/routes/*.rs`, read from the source, as `(method, path)`.
fn every_route() -> Vec<(String, String)> {
    let mut routes = Vec::new();
    for (file, prefix) in [("api.rs", "/api"), ("web.rs", ""), ("probes.rs", "")] {
        let source = std::fs::read_to_string(format!("{}/src/routes/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let mut prefix = prefix;
        for line in source.lines() {
            if line.starts_with("pub fn mcp") {
                prefix = "";
            }
            for method in ["get", "post", "put", "delete", "patch"] {
                let Some(rest) = line.split(&format!(".{method}(\"")).nth(1) else {
                    continue;
                };
                let path = rest.split('"').next().unwrap();
                routes.push((method.to_uppercase(), format!("{prefix}{path}")));
            }
        }
    }
    routes
}

#[laravel::test(app = simulated_app)]
async fn an_mcp_token_opens_nothing_but_mcp(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (_, workstation) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &workstation).await;

    let mut asked = 0;
    for (method, path) in every_route() {
        if method == "POST" && path == "/mcp" {
            continue;
        }
        let sample = path
            .replace("{owner}", "moyn-dev")
            .replace("{repo}", "kitchen")
            .replace("{number}", "1")
            .replace("{name}", "API_KEY")
            .replace(['{', '}'], "");
        let request = || match method.as_str() {
            "GET" => app.get(&sample),
            "POST" => app.post(&sample),
            "PUT" => app.put(&sample),
            "DELETE" => app.delete(&sample),
            other => panic!("{other}"),
        };
        let with_token = request()
            .token(&token)
            .header("accept", "application/json")
            .json(json!({}))
            .await
            .status()
            .as_u16();
        let as_guest = request()
            .header("accept", "application/json")
            .json(json!({}))
            .await
            .status()
            .as_u16();
        assert_eq!(
            with_token, as_guest,
            "{method} {path} answered an MCP token unlike a guest"
        );
        asked += 1;
    }
    assert!(asked > 80, "the routes were read: {asked}");
    assert_eq!(answers(&app, &token).await, 200);

    Ok(())
}

/// Whether a Workstation at `access` may use `tool`, written out apart from the Kitchen's rule.
fn may_use(tool: McpTool, access: &str) -> bool {
    let operates = access != "read-only";
    match tool {
        McpTool::PairLink | McpTool::DeleteBox | McpTool::PreviewLink => false,
        McpTool::StartThread | McpTool::Send | McpTool::HandoffThread | McpTool::LaunchBox => operates,
        McpTool::Whoami
        | McpTool::ListBoxes
        | McpTool::BoxStatus
        | McpTool::BoxStats
        | McpTool::BoxChanges
        | McpTool::BoxHistory
        | McpTool::ToolVersions
        | McpTool::JobLog
        | McpTool::StopBox
        | McpTool::ListSessions
        | McpTool::ReadSession
        | McpTool::SearchSessions
        | McpTool::SessionPrompts
        | McpTool::SessionExport
        | McpTool::ListThreads
        | McpTool::ShowThread
        | McpTool::Attention => true,
    }
}

/// Arguments a tool accepts, naming `machine` where it takes a Box.
fn arguments_for(tool: McpTool, machine: &str) -> Value {
    match tool {
        McpTool::Whoami | McpTool::ListBoxes | McpTool::ToolVersions | McpTool::Attention => json!({}),
        McpTool::SearchSessions | McpTool::SessionExport => json!({}),
        McpTool::LaunchBox => json!({ "target": "moyn-dev/kitchen#7" }),
        McpTool::PreviewLink => json!({ "url": "https://x.com/someone/status/1" }),
        McpTool::JobLog => json!({ "job": 1 }),
        McpTool::DeleteBox => json!({ "box": machine, "confirm": machine }),
        McpTool::ReadSession | McpTool::SessionPrompts => json!({ "box": machine, "session": "s-1" }),
        McpTool::ShowThread | McpTool::HandoffThread => json!({ "box": machine, "thread": "t-1" }),
        McpTool::StartThread => json!({ "box": machine, "message": "Hello" }),
        McpTool::Send => json!({ "box": machine, "thread": "t-1", "message": "Hello" }),
        McpTool::BoxStatus
        | McpTool::BoxStats
        | McpTool::BoxChanges
        | McpTool::BoxHistory
        | McpTool::PairLink
        | McpTool::StopBox
        | McpTool::ListSessions
        | McpTool::ListThreads => json!({ "box": machine }),
    }
}

fn takes_a_box(tool: McpTool) -> bool {
    arguments_for(tool, "x").get("box").is_some()
}

fn claude_with(prompt: &str) -> Vec<u8> {
    let line = json!({"type": "user", "timestamp": "2026-12-16T09:00:00Z", "message": {"content": prompt}});
    tar_of(&[(CLAUDE_PATH, format!("{line}\n").into_bytes())])
}

async fn listed_tools(app: &Application, token: &str) -> Vec<String> {
    mcp(app, token, "tools/list", json!({})).await.assert_ok().json()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

#[laravel::test(app = simulated_app)]
async fn every_tool_follows_the_workstations_access(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    for access in ["read-only", "approval-required", "auto", "full-access"] {
        let (_, workstation) = workstation_of(&app, &browser, access).await;
        let token = mcp_token_of(&app, &browser, &workstation).await;
        let listed = listed_tools(&app, &token).await;
        for tool in McpTool::ALL {
            assert_eq!(
                listed.iter().any(|name| name == tool.name()),
                may_use(tool, access),
                "{access}: {} in tools/list",
                tool.name()
            );
            if !may_use(tool, access) {
                let refused =
                    refusal_text(&mcp_tool(&app, &token, tool.name(), arguments_for(tool, "bob-kitchen-7")).await);
                assert!(refused.contains(tool.name()), "{access}: {refused}");
            }
        }
        let tools = mcp(&app, &token, "tools/list", json!({})).await.json();
        for tool in tools["result"]["tools"].as_array().unwrap() {
            let told = tool.to_string().to_lowercase();
            for refused in ["link_to", "others", "deleted", "preview_link", "x post", "article"] {
                assert!(
                    !told.contains(refused),
                    "{access}: {} names {refused}: {told}",
                    tool["name"]
                );
            }
            let inputs = tool["inputSchema"]["properties"].to_string();
            assert!(
                !inputs.contains("link_to") && !inputs.contains("\"boxes\"") && !inputs.contains("\"others\""),
                "{access}: {inputs}"
            );
        }
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_is_not_the_workstations_reads_like_one_that_does_not_exist(
    app: Application,
) -> laravel::Result<()> {
    let project = Project::new();
    let processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    sign_in(&app, &Person::new("ada").writes("moyn-dev/kitchen")).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let (_, home) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    let (others, _) = launched_box("bob", "kitchen", 8).await?;
    choose(&others, &home).await;
    let (unlinked, _) = launched_box("bob", "kitchen", 9).await?;
    let (adas, _) = launched_box("ada", "kitchen", 7).await?;
    for machine in [&others.machine, &unlinked.machine, &adas.machine] {
        project.run(machine);
    }

    let typed = [
        others.machine.clone(),
        format!("B-{}", others.id),
        unlinked.machine.clone(),
        adas.machine.clone(),
        format!("B-{}", adas.id),
        "bob-kitchen-404".to_owned(),
        "B-404".to_owned(),
    ];
    let before = processes.ran().len();
    for tool in McpTool::ALL
        .into_iter()
        .filter(|tool| takes_a_box(*tool) && may_use(*tool, "auto"))
    {
        for name in &typed {
            let refused = refusal_text(&mcp_tool(&app, &token, tool.name(), arguments_for(tool, name)).await);
            assert_eq!(refused, format!("No Box `{name}` of yours."), "{}", tool.name());
        }
    }
    assert_eq!(processes.ran().len(), before, "the gate ran no sc");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_moved_to_another_workstation_is_out_of_reach_at_the_next_call(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let (_, home) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    project.run(&record.machine);
    let listed = |answer: Value| -> Vec<String> {
        answer["structuredContent"]["boxes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["machine"].as_str().unwrap().to_owned())
            .collect()
    };

    assert!(listed(mcp_tool(&app, &token, "list_boxes", json!({})).await).is_empty());
    app.post("/settings/workstation-rules")
        .with_cookies_from(&browser)
        .json(json!({ "scope": "everything_else", "workstation_id": laptop.id }))
        .await
        .assert_redirect_to("/settings");
    assert_eq!(
        listed(mcp_tool(&app, &token, "list_boxes", json!({})).await),
        vec![record.machine.clone()]
    );
    let history = mcp_tool(&app, &token, "box_history", json!({ "box": record.machine })).await;
    assert_eq!(history["isError"], false, "{history}");
    let whoami = mcp_tool(&app, &token, "whoami", json!({})).await;
    assert_eq!(
        whoami["structuredContent"]["workstation"],
        laptop.workstation_id().to_string()
    );
    assert_eq!(whoami["structuredContent"]["access"], "auto");

    choose(&record, &home).await;
    assert!(listed(mcp_tool(&app, &token, "list_boxes", json!({})).await).is_empty());
    assert_eq!(
        refusal_text(&mcp_tool(&app, &token, "box_history", json!({ "box": record.machine })).await),
        format!("No Box `{}` of yours.", record.machine)
    );

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn inputs_that_reach_past_the_workstation_are_refused_not_ignored(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;

    for (tool, arguments) in [
        ("list_boxes", json!({ "view": "others" })),
        ("list_boxes", json!({ "view": "deleted" })),
        ("tool_versions", json!({ "boxes": "others" })),
        (
            "launch_box",
            json!({ "target": "moyn-dev/kitchen#7", "link_to": "none" }),
        ),
    ] {
        let refused = refusal_text(&mcp_tool(&app, &token, tool, arguments.clone()).await);
        assert!(
            refused.starts_with("A Workstation's MCP access"),
            "{tool} {arguments}: {refused}"
        );
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_job_log_is_read_only_for_a_launch_stop_or_delete_of_the_workstations_box(
    app: Application,
) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let (_, home) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    let (own, mut launch) = launched_box("bob", "kitchen", 7).await?;
    choose(&own, &laptop).await;
    update!(launch { box_id: Some(own.id) }).await?;
    let (others, mut elsewhere) = launched_box("bob", "kitchen", 8).await?;
    choose(&others, &home).await;
    update!(elsewhere {
        box_id: Some(others.id)
    })
    .await?;
    let build = create!(Job {
        kind: JobKind::Build,
        machine: "build0123456789abcdef",
        user_id: user("bob").await?.id,
        owner: "moyn-dev",
        repo: "kitchen",
        state: JobState::Done,
        box_id: Some(own.id),
    })
    .await?;

    let read = mcp_tool(&app, &token, "job_log", json!({ "job": launch.id })).await;
    assert_eq!(read["isError"], false, "{read}");
    for job in [elsewhere.id, build.id, 4040] {
        assert_eq!(
            refusal_text(&mcp_tool(&app, &token, "job_log", json!({ "job": job })).await),
            format!("No job {job} of yours.")
        );
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn sessions_are_searched_and_read_only_on_the_workstations_boxes(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let disk = storage::fake("local")?;
    let browser = sign_in(&app, &bob()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let (_, home) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    let mut captures = Vec::new();
    for (number, workstation) in [(7, &laptop), (8, &home)] {
        let (record, _) = launched_box("bob", "kitchen", number).await?;
        choose(&record, workstation).await;
        let mut capture = deleted_archive("bob", "kitchen", number).await?;
        update!(capture {
            box_id: Some(record.id),
            deleted_at: None,
        })
        .await?;
        keep(&disk, &mut capture, &claude_with(&format!("Prompt on Box {number}"))).await?;
        captures.push(capture);
    }
    let mut gone = deleted_archive("bob", "kitchen", 6).await?;
    keep(&disk, &mut gone, &claude_with("Prompt on a deleted Box")).await?;
    index::run(50).await?;

    let found = mcp_tool(&app, &token, "search_sessions", json!({})).await;
    assert_eq!(found["structuredContent"]["total"], 1, "{found}");
    let exported = mcp_tool(&app, &token, "session_export", json!({})).await;
    assert_eq!(exported["isError"], false, "{exported}");
    assert!(!exported.to_string().contains("bob-kitchen-8"), "{exported}");

    let own = format!("A-{}", captures[0].id);
    let listed = mcp_tool(&app, &token, "list_sessions", json!({ "box": own })).await;
    assert_eq!(listed["isError"], false, "{listed}");
    for typed in [format!("A-{}", captures[1].id), format!("A-{}", gone.id)] {
        assert_eq!(
            refusal_text(&mcp_tool(&app, &token, "list_sessions", json!({ "box": typed })).await),
            format!("No Box `{typed}` of yours.")
        );
    }

    Ok(())
}

fn launcher() -> Person {
    Person::new("bob")
        .writes("moyn-dev/kitchen,moyn-dev/other")
        .issues("moyn-dev/kitchen#1,moyn-dev/kitchen#2,moyn-dev/kitchen#3,moyn-dev/kitchen#4,moyn-dev/kitchen#5")
}

async fn every_else_to(app: &Application, browser: &TestResponse, workstation: &Workstation) {
    app.post("/settings/workstation-rules")
        .with_cookies_from(browser)
        .json(json!({ "scope": "everything_else", "workstation_id": workstation.id }))
        .await
        .assert_redirect_to("/settings");
}

async fn set_launching(app: &Application, browser: &TestResponse, workstation: &Workstation, launch: bool, limit: u64) {
    app.put(format!(
        "/settings/workstations/{}/launching",
        workstation.workstation_id()
    ))
    .with_cookies_from(browser)
    .json(json!({ "launch": launch, "box_limit": limit }))
    .await
    .assert_redirect_to("/settings");
}

async fn launch_issue(app: &Application, token: &str, number: u64) -> Value {
    mcp_tool(
        app,
        token,
        "launch_box",
        json!({ "target": format!("moyn-dev/kitchen#{number}") }),
    )
    .await
}

async fn record_named(machine: &str) -> laravel::Result<Option<BoxRecord>> {
    BoxRecord::first_where(BoxRecord::machine.eq(machine)).await
}

#[laravel::test(app = simulated_app)]
async fn a_workstation_launches_what_the_rules_give_it_up_to_its_limit(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let queue = queue::fake();
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;

    let refused = refusal_text(&launch_issue(&app, &token, 1).await);
    assert!(refused.contains("does not launch for moyn-dev/kitchen"), "{refused}");
    assert!(record_named("bob-kitchen-1").await?.is_none());
    assert_eq!(Job::query().count().await?, 0);

    every_else_to(&app, &browser, &laptop).await;
    set_launching(&app, &browser, &laptop, true, 2).await;
    for number in [1, 2] {
        let launched = launch_issue(&app, &token, number).await;
        assert_eq!(launched["isError"], false, "{launched}");
        let record = record_named(&format!("bob-kitchen-{number}"))
            .await?
            .expect("the record");
        assert_eq!(record.link_to(), LinkChoice::Workstation(laptop.workstation_id()));
        let job = Job::first_where(Job::box_id.eq(record.id)).await?.expect("the job");
        assert!(job.via_workstation);
        assert_eq!(job.workstation_id, Some(laptop.id));
    }
    queue.assert_pushed_times::<LaunchBox>(2);

    let refused = refusal_text(&launch_issue(&app, &token, 3).await);
    assert!(
        refused.contains("2 Boxes running or launching, its limit of 2"),
        "{refused}"
    );
    assert!(record_named("bob-kitchen-3").await?.is_none());
    let again = launch_issue(&app, &token, 1).await;
    assert_eq!(
        again["isError"], false,
        "a Box that is launching already counts once: {again}"
    );
    queue.assert_pushed_times::<LaunchBox>(2);

    set_launching(&app, &browser, &laptop, false, 5).await;
    let refused = refusal_text(&launch_issue(&app, &token, 3).await);
    assert!(refused.starts_with("Launching is switched off"), "{refused}");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_of_another_workstation_reads_like_a_target_outside_the_rules(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let queue = queue::fake();
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let (_, home) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    let outside_the_rules = refusal_text(&launch_issue(&app, &token, 1).await);

    every_else_to(&app, &browser, &laptop).await;
    let (record, _) = launched_box("bob", "kitchen", 1).await?;
    choose(&record, &home).await;
    let another_workstations_box = refusal_text(&launch_issue(&app, &token, 1).await);

    assert_eq!(another_workstations_box.as_bytes(), outside_the_rules.as_bytes());
    queue.assert_not_pushed::<LaunchBox>();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_link_launch_from_a_workstation_is_refused_and_starts_nothing(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let processes = project.fake().prevent_stray_processes();
    let queue = queue::fake();
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    every_else_to(&app, &browser, &laptop).await;
    let ran = processes.ran().len();

    for arguments in [
        json!({ "target": "https://x.com/someone/status/1" }),
        json!({ "target": "https://example.com/an-article", "message": "Read it" }),
    ] {
        let refused = refusal_text(&mcp_tool(&app, &token, "launch_box", arguments).await);
        assert_eq!(refused, workstation_mcp_link_sentence());
    }
    let preview = refusal_text(
        &mcp_tool(
            &app,
            &token,
            "preview_link",
            json!({ "url": "https://x.com/someone/status/1" }),
        )
        .await,
    );
    assert!(preview.contains("never uses preview_link"), "{preview}");

    queue.assert_not_pushed::<LaunchBox>();
    assert_eq!(Job::query().count().await?, 0);
    assert_eq!(LinkDraft::query().count().await?, 0);
    assert_eq!(processes.ran().len(), ran, "no sc ran");

    Ok(())
}

fn workstation_mcp_link_sentence() -> &'static str {
    "A Workstation's MCP access launches a GitHub repository, issue or pull request only. A link to an X post or an article has no repository the person's rules could give to this Workstation, so the person launches it in the Kitchen."
}

/// A Box of another Workstation, made with `request_id` "r1" for issue 1.
async fn request_made_elsewhere(home: &Workstation) -> laravel::Result<BoxRecord> {
    let (record, _) = launched_box("bob", "kitchen", 1).await?;
    let mut record = choose(&record, home).await;
    update!(record {
        launch_request: Some("r1")
    })
    .await?;
    Ok(record)
}

#[laravel::test(app = simulated_app)]
async fn a_request_id_of_another_workstations_box_reads_like_a_target_outside_the_rules(
    app: Application,
) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let queue = queue::fake();
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let (_, home) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    request_made_elsewhere(&home).await?;
    let another = |request: &str| json!({ "target": "moyn-dev/kitchen#2", "new": true, "request_id": request });

    let outside_the_rules = refusal_text(&mcp_tool(&app, &token, "launch_box", another("r2")).await);
    every_else_to(&app, &browser, &laptop).await;
    let used_elsewhere = refusal_text(&mcp_tool(&app, &token, "launch_box", another("r1")).await);

    assert_eq!(used_elsewhere.as_bytes(), outside_the_rules.as_bytes());
    queue.assert_not_pushed::<LaunchBox>();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_another_workstation_would_get_by_request_or_pull_request_is_not_launched(
    app: Application,
) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let queue = queue::fake();
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let (_, home) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    let outside_the_rules = refusal_text(&launch_issue(&app, &token, 3).await);
    every_else_to(&app, &browser, &laptop).await;

    // The Box the request ID made, for the same target.
    request_made_elsewhere(&home).await?;
    let by_request = mcp_tool(
        &app,
        &token,
        "launch_box",
        json!({ "target": "moyn-dev/kitchen#1", "new": true, "request_id": "r1" }),
    )
    .await;
    assert_eq!(refusal_text(&by_request), outside_the_rules);

    // Issue 4's pull request Box, which a launch of issue 4 answers with.
    let pull = create!(BoxRecord {
        machine: "bob-kitchen-pr4",
        user_id: user("bob").await?.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "pull",
        number: 4_u64,
        branch: "issues/4",
        title: "Recorded pull request 4",
        launched_at: laravel::now(),
    })
    .await?;
    choose(&pull, &home).await;
    assert_eq!(refusal_text(&launch_issue(&app, &token, 4).await), outside_the_rules);

    queue.assert_not_pushed::<LaunchBox>();
    assert_eq!(Job::query().filter(Job::machine.eq("bob-kitchen-4")).count().await?, 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn launching_is_not_switched_off_by_a_request_that_leaves_it_out(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;

    app.put(format!("/settings/workstations/{}/launching", laptop.workstation_id()))
        .with_cookies_from(&browser)
        .header("accept", "application/json")
        .json(json!({ "box_limit": 3 }))
        .await
        .assert_unprocessable();
    let stored = Workstation::find(laptop.id).await?.unwrap();
    assert!(stored.mcp_launch);
    assert_eq!(stored.box_limit, 5);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_sibling_the_rules_give_elsewhere_refuses_the_launch(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let queue = queue::fake();
    let person = launcher().with("kitchen_setup", "[github]\nrepositories = [\"other\"]\n");
    let browser = sign_in(&app, &person).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    app.post("/settings/workstation-rules")
        .with_cookies_from(&browser)
        .json(json!({ "scope": "repository", "subject": "moyn-dev/kitchen", "workstation_id": laptop.id }))
        .await
        .assert_redirect_to("/settings");

    let refused = refusal_text(&launch_issue(&app, &token, 1).await);
    assert!(refused.contains("names the sibling repository other"), "{refused}");
    queue.assert_not_pushed::<LaunchBox>();

    every_else_to(&app, &browser, &laptop).await;
    let launched = launch_issue(&app, &token, 1).await;
    assert_eq!(launched["isError"], false, "{launched}");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launch_whose_workstation_switched_launching_off_stops_in_its_job(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake();
    let queue = queue::fake();
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    every_else_to(&app, &browser, &laptop).await;
    let launched = launch_issue(&app, &token, 1).await;
    assert_eq!(launched["isError"], false, "{launched}");
    set_launching(&app, &browser, &laptop, false, 5).await;

    let pushed = queue.pushed::<LaunchBox>();
    let queued = pushed[0].job();
    app.job(LaunchBox {
        job: queued.job.clone(),
        token: queued.token.clone(),
        thread: None,
        update_t3: queued.update_t3,
    })
    .await
    .assert_succeeded();
    let job = Job::find(queued.job.id).await?.unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.failure.as_deref(), Some(workstation_launch::JOB_STOPPED));

    Ok(())
}

/// A Kitchen whose queue cannot take a job: its table is not there, so a push fails after the
/// transaction that dispatched it has committed.
fn queue_down_app() -> Application {
    kitchen()
        .with_envs([
            ("QUEUE_CONNECTION", "database"),
            ("DB_QUEUE_TABLE", "no_such_queue_table"),
        ])
        .create()
}

#[laravel::test(app = queue_down_app)]
async fn a_launch_whose_queue_fails_after_the_commit_ends_its_job(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    every_else_to(&app, &browser, &laptop).await;
    set_launching(&app, &browser, &laptop, true, 1).await;

    for number in [1, 2] {
        let refused = refusal_text(&launch_issue(&app, &token, number).await);
        assert_eq!(
            refused, "The Kitchen could not queue the launch. Try again.",
            "#{number}"
        );
        let record = record_named(&format!("bob-kitchen-{number}"))
            .await?
            .expect("the record");
        let job = Job::first_where(Job::box_id.eq(record.id)).await?.expect("the job");
        assert_eq!(job.state, JobState::Failed, "#{number}: the job is not left queued");
    }

    Ok(())
}

/// An application whose database commits, so launches at once hold their own connections.
fn committing_app() -> Application {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let file = std::env::temp_dir().join(format!(
        "kitchen-workstation-mcp-test-{}-{}.sqlite",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    ));

    app::testing::committing(&format!("sqlite://{}?mode=rwc&busy_timeout=5000", file.display()))
        .with_envs([
            ("APP_URL", KITCHEN),
            ("KITCHEN_GITHUB_ORG", ORG),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

struct OwnDatabase(String);

impl Drop for OwnDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
        }
    }
}

/// The limit holds when launches arrive at once. A launch counts its Workstation's Boxes under
/// SQLite's write lock, which it takes with the transaction's first statement: from its count to
/// its claim no other connection writes, so no other launch can add a Box the count missed. The
/// tasks after that share the test's one pooled connection; the pause is what puts a second
/// connection inside the window.
#[laravel::test(app = committing_app)]
async fn launches_at_once_never_pass_the_limit(app: Application) -> laravel::Result<()> {
    let database = OwnDatabase(
        db::query!("select file from pragma_database_list where name = 'main'")
            .scalar::<String>()
            .await?
            .expect("the test database is a file"),
    );
    app.command("migrate --force").await.assert_successful();
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let _queue = queue::fake();
    let browser = sign_in(&app, &launcher()).await;
    let (_, laptop) = workstation_of(&app, &browser, "auto").await;
    let token = mcp_token_of(&app, &browser, &laptop).await;
    every_else_to(&app, &browser, &laptop).await;
    set_launching(&app, &browser, &laptop, true, 2).await;
    let launch = |number: u64| {
        let (app, token) = (app.clone(), token.clone());
        laravel::task::spawn(async move { launch_issue(&app, &token, number).await })
    };

    workstation_launch::pause::arm();
    let first = launch(1);
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        workstation_launch::pause::until_counted(),
    )
    .await
    .expect("the launch counted");
    let mut other = SqliteConnectOptions::new()
        .filename(&database.0)
        .busy_timeout(std::time::Duration::from_millis(200))
        .connect()
        .await?;
    let beside = sqlx::query("begin immediate").execute(&mut other).await;
    if beside.is_ok() {
        sqlx::query("rollback").execute(&mut other).await?;
    }
    workstation_launch::pause::go_on();
    let answer = first.await.expect("the launch ran");
    assert!(
        beside.is_err(),
        "another connection took the write lock while a launch stood between its count and its claim"
    );
    assert_eq!(answer["isError"], false, "{answer}");

    let at_once: Vec<_> = (2..=5).map(launch).collect();
    let mut answers = Vec::new();
    for launching in at_once {
        answers.push(launching.await.expect("the launch ran"));
    }
    let launched = answers.iter().filter(|answer| answer["isError"] == false).count();
    assert_eq!(launched, 1, "{answers:?}");
    for refused in answers.iter().filter(|answer| answer["isError"] == true) {
        assert!(refusal_text(refused).contains("its limit of 2"), "{refused}");
    }
    assert_eq!(Job::query().count().await?, 2);
    assert_eq!(BoxRecord::query().count().await?, 2);

    Ok(())
}
