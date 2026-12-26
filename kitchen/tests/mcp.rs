mod support;

use app::actions::jot;
use app::actions::launch::FirstThread;
use app::jobs::LaunchBox;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel::{process, queue};
use serde_json::{Value, json};
use support::cli::*;

async fn rpc(app: &Application, method: &str, params: Value) -> Value {
    let result = post(
        app,
        "mcp-test-bearer",
        "/mcp",
        json!({"jsonrpc":"2.0","id":"client-1","method":method,"params":params}),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(result["id"], "client-1");
    assert_eq!(result["jsonrpc"], "2.0");
    result
}

async fn call_tool(app: &Application, name: &str, arguments: Value) -> Value {
    let response = rpc(app, "tools/call", json!({"name":name,"arguments":arguments})).await;
    assert_eq!(response["result"]["isError"], false, "{response}");
    response["result"]["structuredContent"].clone()
}

async fn linked(app: &Application, person: Person) -> laravel::Result<()> {
    sign_in(app, &person).await;
    jot::set(&user(person.login).await?, "box-test-bearer").await?.unwrap();
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn stateless_handshake_discovery_and_guard(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada", "ada"]);
    linked(&app, Person::new("ada")).await?;
    let ping = json!({"jsonrpc":"2.0","id":9,"method":"ping"});
    app.post("/mcp")
        .token("mcp-test-bearer")
        .header("origin", "https://elsewhere.test")
        .json(&ping)
        .await
        .assert_status(403);
    app.post("/mcp").json(&ping).await.assert_status(401);
    let refused = post(&app, "box-test-bearer", "/mcp", ping)
        .await
        .assert_status(403)
        .json();
    assert_eq!(refused["id"], 9);
    assert!(refused["error"]["message"].as_str().unwrap().contains("from a Box"));
    let init = rpc(&app, "initialize", json!({"protocolVersion":"2025-06-18"})).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    post(
        &app,
        "mcp-test-bearer",
        "/mcp",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await
    .assert_status(202);
    assert_eq!(rpc(&app, "ping", json!({})).await["result"], json!({}));
    let list = rpc(&app, "tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 24);
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object");
    }
    assert_eq!(call_tool(&app, "whoami", json!({})).await["login"], "ada");
    assert_eq!(rpc(&app, "unknown", json!({})).await["error"]["code"], -32601);
    for params in [
        json!({"name":"unknown"}),
        json!({"name":"delete_box","arguments":{"box":"a"}}),
        json!({"name":"send","arguments":{"box":"a","thread":"b","message":"hi","wait":2}}),
        json!({"name":"handoff_thread","arguments":{"box":"a"}}),
        json!({"name":"handoff_thread","arguments":{"box":"a","thread":"b","note":" "}}),
    ] {
        assert_eq!(rpc(&app, "tools/call", params).await["error"]["code"], -32602);
    }
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn attention_caches_only_redacted_snapshots_and_respects_reach(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada", "ada"]);
    sign_in(&app, &Person::new("bob")).await;
    linked(&app, Person::new("ada").reads("moyn-dev/restricted")).await?;
    for n in 1..=5 {
        launched_box("ada", "demo", n).await?;
    }
    launched_box("bob", "restricted", 1).await?;
    let mut entries: Vec<_> = (1..=4)
        .map(|n| json!({"name":format!("ada-demo-{n}"),"kind":"machine","state":if n==4 {"stopped"} else {"running"}}))
        .collect();
    entries.push(json!({"name":"bob-restricted-1","kind":"machine","state":"running"}));
    let shell = json!({"threads":[
        {"id":"plan","status":"completed","hasActionableProposedPlan":true,"title":"Review"},
        {"id":"ask","status":"running","pendingRuntimeRequest":{"kind":"user_input","id":"request","blocking":true},"title":"Ask","since":"2026-12-01T10:00:00Z","request":"Allow ghp_0123456789abcdefghijABCDEFGHIJ0123?"},
        {"id":"parent","title":"parent","status":"waiting","blockedOnThreadWait":true},{"id":"run","title":"run","status":"running"},{"id":"done","title":"done","status":"idle"},
        {"id":"tasks","title":"tasks","status":"completed","pendingBackgroundTasks":[{"kind":"subagent"},{"kind":"command"}]}
    ]});
    let processes = process::fake()
        .with("sc ls --json *", json!({"listings":[{"entries":entries}]}).to_string())
        .with(
            "sc connect -q */ada-demo-1 -- *bash -s*",
            format!(
                "Pairings: []\nDevices: [{},{}]\nThreads: {shell}",
                json!({"client":{"label":"Kitchen cleanup"}}),
                json!({"sessionId":"device","issuedAt":"now","connected":true,"client":{"label":"Laptop"}})
            ),
        )
        .with(
            "sc connect -q */ada-demo-2 -- *bash -s*",
            "Pairings: []\nDevices: []\nThreads: {\"threads\":[{\"title\":\"Busy\",\"id\":\"busy\",\"status\":\"running\"}]}",
        )
        .with("sc connect -q */ada-demo-3 -- *bash -s*", "T3: unknown\n")
        .prevent_stray_processes();
    let attention = call_tool(&app, "attention", json!({})).await;
    assert_eq!(attention["unknown"], json!(["ada-demo-3", "ada-demo-5"]));
    assert_eq!(attention["waiting"].as_array().unwrap().len(), 2);
    assert_eq!(attention["waiting"][1]["asks"], "Allow [secret]?");
    assert_eq!(attention["waiting"][1]["since"], "2026-12-01T10:00:00Z");
    let needs = attention["needs_a_look"].as_array().unwrap();
    assert_eq!(needs.len(), 2, "the waiting ones: {attention}");
    // The shape agents read (#551 moved the page's lists to the Warnings page, not these).
    let fields = |value: &Value| {
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        fields(&attention),
        ["large_context", "needs_a_look", "unknown", "waiting"]
    );
    assert_eq!(
        fields(&needs[0]),
        [
            "agent",
            "box",
            "direct",
            "health",
            "phase",
            "since_commit_usd",
            "thread",
            "title"
        ]
    );
    assert_eq!(
        fields(&attention["waiting"][0]),
        ["asks", "box", "since", "thread", "title"]
    );
    assert_eq!(needs[1]["health"]["state"], "waiting");
    assert_eq!(needs[1]["thread"], attention["waiting"][1]["thread"]);
    assert_eq!(needs[1]["direct"], false);
    assert_eq!(attention, call_tool(&app, "attention", json!({})).await);
    let runs = |prefix: &str| {
        processes
            .ran()
            .iter()
            .filter(|cmd| cmd.command().starts_with(prefix))
            .count()
    };
    assert_eq!(runs("sc ls "), 1);
    assert_eq!(runs("sc connect "), 3);
    let status = call_tool(&app, "box_status", json!({"box":"ada-demo-1"})).await;
    assert_eq!(
        status["t3"],
        json!({"state":"running","linked_devices":1,"waiting":2,"working":3,"settled":1,
            "health":{"waiting":2,"looping":0,"stalled":0,"slow":0,"healthy":3},"needs_a_look":needs})
    );
    for name in ["list_threads", "show_thread", "start_thread", "send", "handoff_thread"] {
        let mut args = json!({"box":"bob-restricted-1"});
        if matches!(name, "send" | "show_thread" | "handoff_thread") {
            args["thread"] = json!("t");
        }
        if matches!(name, "send" | "start_thread") {
            args["message"] = json!("hi");
        }
        let result = rpc(&app, "tools/call", json!({"name":name,"arguments":args})).await;
        assert_eq!(result["result"]["isError"], true, "{result}");
    }
    assert_eq!(runs("sc connect "), 3);
    app.travel(31.seconds());
    assert_eq!(attention, call_tool(&app, "attention", json!({})).await);
    assert_eq!(runs("sc connect "), 6);
    Ok(())
}

/// A Box's visible ID (#421): in the answers, and as the `box` argument of every tool.
#[laravel::test(app = simulated_app)]
async fn a_box_is_named_by_its_id_as_well_as_its_machine_name(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada", "ada"]);
    sign_in(&app, &Person::new("bob")).await;
    linked(&app, Person::new("ada").reads("moyn-dev/demo")).await?;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let (hidden, _) = launched_box("bob", "restricted", 1).await?;
    let id = format!("B-{}", record.id);
    let _processes = process::fake()
        .with(
            "sc ls --json *",
            json!({"listings":[{"entries":[{"name":"ada-demo-1","kind":"machine","state":"stopped"}]}]}).to_string(),
        )
        .prevent_stray_processes();

    let listed = call_tool(&app, "list_boxes", json!({})).await;
    assert_eq!(listed["boxes"][0]["id"], id, "{listed}");
    for named in [id.as_str(), &id.to_lowercase(), "ada-demo-1"] {
        let status = call_tool(&app, "box_status", json!({"box": named})).await;
        assert_eq!((&status["id"], &status["machine"]), (&json!(id), &json!("ada-demo-1")));
    }

    let call = |name: &'static str, args: Value| {
        let app = &app;
        async move { rpc(app, "tools/call", json!({"name":name,"arguments":args})).await["result"].clone() }
    };
    // Someone else's Box by its ID is no more found than by its name, and an unknown ID is none.
    for named in [format!("B-{}", hidden.id), "bob-restricted-1".into(), "B-999".into()] {
        let refused = call("box_status", json!({"box": named})).await;
        assert_eq!(refused["isError"], true);
        assert_eq!(
            refused["content"][0]["text"],
            "No such item, or you do not have access to it."
        );
    }
    // A delete is confirmed with the exact machine name, never the ID.
    let refused = call("delete_box", json!({"box": id, "confirm": id})).await;
    assert_eq!(
        refused["content"][0]["text"],
        "Confirm deletion with the exact Box name."
    );

    let tools = rpc(&app, "tools/list", json!({})).await;
    let status = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "box_status")
        .unwrap();
    assert!(
        status["inputSchema"]["properties"]["box"]["description"]
            .as_str()
            .unwrap()
            .contains("B-42")
    );
    Ok(())
}

/// `pair_link` also answers "Open in T3"'s stable link (#424), by the Box's machine name.
#[laravel::test(app = simulated_app)]
async fn pair_link_answers_the_open_in_t3_link(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada", "ada"]);
    linked(&app, Person::new("ada").writes("moyn-dev/demo")).await?;
    let (record, _) = launched_box("ada", "demo", 1).await?;
    let _processes = process::fake()
        .with(
            "sc ls --json *",
            json!({"listings":[{"entries":[{"name":"ada-demo-1","kind":"machine","state":"running","privateIP":"10.0.0.5"}]}]})
                .to_string(),
        )
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-1\nPairing URL: http://0.0.0.0:3773/pair#token=abc\nApp link: t3code://pair?token=abc\n",
        )
        .prevent_stray_processes();

    let answer = call_tool(&app, "pair_link", json!({"box": format!("B-{}", record.id)})).await;
    assert_eq!(
        answer["open_url"],
        format!("{KITCHEN}/boxes/ada-demo-1/t3/open"),
        "{answer}"
    );
    assert_eq!(answer["pairing_url"], "http://10.0.0.5:3773/pair#token=abc");
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn launch_box_with_a_message_hands_the_launch_that_thread(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada", "ada", "ada", "ada"]);
    linked(
        &app,
        Person::new("ada")
            .writes("moyn-dev/demo")
            .issues("moyn-dev/demo#4,moyn-dev/demo#5"),
    )
    .await?;
    let queue = queue::fake();
    let machines = Machines::default();
    let _processes = launch_project(&machines).prevent_stray_processes();

    let launched = call_tool(
        &app,
        "launch_box",
        json!({"target":"moyn-dev/demo#4","message":"Build the sessions explorer","title":"Sessions","model":"gpt-5.5"}),
    )
    .await;
    assert_eq!(launched["state"], "launching", "{launched}");
    let plain = call_tool(&app, "launch_box", json!({"target":"moyn-dev/demo#5"})).await;
    assert_eq!(plain["state"], "launching", "{plain}");

    let threads: Vec<_> = queue
        .pushed::<LaunchBox>()
        .iter()
        .map(|pushed| (pushed.job().job.machine.clone(), pushed.job().thread.clone()))
        .collect();
    assert_eq!(
        threads,
        vec![
            (
                "ada-demo-4".to_owned(),
                FirstThread::given(Some("Build the sessions explorer"), Some("Sessions"), Some("gpt-5.5")),
            ),
            ("ada-demo-5".to_owned(), None),
        ]
    );

    // The Box is launching already, so a second message would start nothing: it is refused, not dropped.
    let again = rpc(
        &app,
        "tools/call",
        json!({"name":"launch_box","arguments":{"target":"moyn-dev/demo#4","message":"And another"}}),
    )
    .await;
    assert_eq!(again["result"]["isError"], true, "{again}");
    assert!(again.to_string().contains("start_thread"), "{again}");
    queue.assert_pushed_times::<LaunchBox>(2);
    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn launch_box_with_new_launches_another_box_and_a_retry_gets_the_same_one(
    app: Application,
) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada", "ada", "ada", "ada", "ada"]);
    linked(&app, Person::new("ada").writes("moyn-dev/demo")).await?;
    let queue = queue::fake();
    let machines = Machines::default();
    let _processes = launch_project(&machines).prevent_stray_processes();

    let first = call_tool(&app, "launch_box", json!({"target":"moyn-dev/demo"})).await;
    assert_eq!(
        (first["machine"].clone(), first["existing"].clone()),
        (json!("ada-demo"), json!(false))
    );
    let again = call_tool(&app, "launch_box", json!({"target":"moyn-dev/demo"})).await;
    assert_eq!(again["job"], first["job"]);
    assert_eq!(
        (again["existing"].clone(), again["started"].clone()),
        (json!(true), json!(false))
    );

    let another = call_tool(
        &app,
        "launch_box",
        json!({"target":"moyn-dev/demo","new":true,"request_id":"agent-1"}),
    )
    .await;
    assert_eq!(another["machine"], "ada-demo-i2");
    assert_ne!(another["job"], first["job"]);
    assert_eq!(another["started"], true);
    let retried = call_tool(
        &app,
        "launch_box",
        json!({"target":"moyn-dev/demo","new":true,"request_id":"agent-1"}),
    )
    .await;
    assert_eq!(
        (retried["machine"].clone(), retried["job"].clone()),
        (json!("ada-demo-i2"), another["job"].clone())
    );
    assert!(
        retried["note"]
            .as_str()
            .unwrap_or_default()
            .starts_with("This request made Box ada-demo-i2 already."),
        "{retried}"
    );
    let third = call_tool(&app, "launch_box", json!({"target":"moyn-dev/demo","new":true})).await;
    assert_eq!(third["machine"], "ada-demo-i3");
    queue.assert_pushed_times::<LaunchBox>(3);

    let listed = call_tool(&app, "list_boxes", json!({})).await;
    let names: Vec<&str> = listed["boxes"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|row| row["machine"].as_str())
        .collect();
    for machine in ["ada-demo", "ada-demo-i2", "ada-demo-i3"] {
        assert!(names.contains(&machine), "{machine} in {names:?}");
    }
    Ok(())
}

/// A link launches only from its preview (#613, ADR-0008, decisions 2 and 19).
#[laravel::test(app = simulated_app)]
async fn launch_box_launches_a_link_only_from_its_preview(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["ada", "ada", "ada"]);
    linked(&app, Person::new("ada")).await?;
    let processes = process::fake().prevent_stray_processes();

    let link = "https://x.com/i/status/1870000000000000020";
    let refused = rpc(
        &app,
        "tools/call",
        json!({"name":"launch_box","arguments":{"target":link,"message":"Explain it."}}),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused.to_string().contains("Preview it first"), "{refused}");

    let no_link = rpc(
        &app,
        "tools/call",
        json!({"name":"preview_link","arguments":{"url":"not a link"}}),
    )
    .await;
    assert_eq!(no_link["result"]["isError"], true, "{no_link}");
    assert!(processes.ran().is_empty());

    Ok(())
}
