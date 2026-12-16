//! The MCP tool `box_stats` (#427): the same access as the statistics page, no `sc`.

mod support;

use app::actions::jot;
use laravel::model::update;
use laravel::process;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

async fn rpc(app: &Application, method: &str, params: Value) -> Value {
    post(
        app,
        "mcp-test-bearer",
        "/mcp",
        json!({"jsonrpc":"2.0","id":"client-1","method":method,"params":params}),
    )
    .await
    .assert_ok()
    .json()
}

async fn call_tool(app: &Application, name: &str, arguments: Value) -> Value {
    let response = rpc(app, "tools/call", json!({"name":name,"arguments":arguments})).await;
    assert_eq!(response["result"]["isError"], false, "{response}");
    response["result"]["structuredContent"].clone()
}

async fn refused(app: &Application, arguments: Value) -> bool {
    let response = rpc(app, "tools/call", json!({"name":"box_stats","arguments":arguments})).await;
    response["result"]["isError"] == true || response["error"].is_object()
}

#[laravel::test(app = simulated_app)]
async fn box_stats_answers_for_who_sees_the_box_and_runs_no_sc(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada"; 16]);
    sign_in(&app, &Person::new("bob").writes("moyn-dev/restricted")).await;
    sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    jot::set(&user("ada").await?, "box-test-bearer").await?.unwrap();
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let (hidden, _) = launched_box("bob", "restricted", 1).await?;
    let (old, _) = launched_box("ada", "demo", 2).await?;
    let mut archive = deleted_archive("ada", "demo", 2).await?;
    update!(archive { box_id: old.id }).await?;
    old.clone().delete().await?;
    support::stats::seed(record.id, 1).await?;
    support::stats::seed(old.id, 2).await?;
    let processes = process::fake().prevent_stray_processes();

    let tools = rpc(&app, "tools/list", json!({})).await;
    let tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "box_stats")
        .expect("box_stats is listed");
    assert_eq!(tool["inputSchema"]["required"], json!(["box"]));
    assert_eq!(
        tool["inputSchema"]["properties"]["range"]["enum"],
        json!(["1h", "6h", "24h", "7d", "30d"])
    );

    let by_name = call_tool(&app, "box_stats", json!({"box": "ada-demo-1"})).await;
    assert_eq!(by_name["machine"], "ada-demo-1");
    assert_eq!(by_name["state"], "live");
    assert_eq!(by_name["range"], "24h");
    assert_eq!(by_name["box_id"], format!("B-{}", record.id));
    assert_eq!(by_name["stats"]["totals"]["tool_calls"], 8);
    assert_eq!(by_name["stats"]["buckets"].as_array().unwrap().len(), 96);
    let by_id = call_tool(
        &app,
        "box_stats",
        json!({"box": format!("B-{}", record.id), "range": "1h"}),
    )
    .await;
    assert_eq!(by_id["range"], "1h");
    assert_eq!(by_id["stats"]["buckets"].as_array().unwrap().len(), 60);
    let gone = call_tool(
        &app,
        "box_stats",
        json!({"box": format!("B-{}", old.id), "range": "7d"}),
    )
    .await;
    assert_eq!(gone["machine"], "ada-demo-2");
    assert_eq!(gone["state"], "deleted");
    assert_eq!(gone["stats"]["totals"]["tool_calls"], 16);

    for named in [
        format!("B-{}", hidden.id),
        "bob-restricted-1".to_owned(),
        "B-999".to_owned(),
    ] {
        assert!(refused(&app, json!({"box": named})).await);
    }
    assert!(refused(&app, json!({"box": "ada-demo-1", "range": "2y"})).await);
    processes.assert_nothing_ran();

    Ok(())
}
