//! MCP's session tools over the session index (#519): a deleted Box's sessions listed, paged
//! from the first byte to the end and from the tail, their prompts and the search, with the
//! web's redaction and access.

mod support;

use app::actions::agent_sessions::index;
use app::models::{AgentSession, Archive, JotIdentity};
use laravel::http::client;
use laravel::model::{create, update};
use laravel::process;
use laravel::storage::{self, FakeDisk};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;
use support::sessions::*;

const SECRET: &str = "STOREDVALUE-7f-no-shape-3";

fn lena() -> Person {
    Person::new("lena").writes("moyn-dev/kitchen")
}

fn bob() -> Person {
    Person::new("bob").reads("moyn-dev/kitchen")
}

fn carol() -> Person {
    Person::new("carol")
}

/// Signs the person in on the web and links their jot identity, so their jot token reaches MCP.
async fn signed_in(app: &Application, person: &Person) -> laravel::Result<TestResponse> {
    let page = sign_in(app, person).await;
    create!(JotIdentity {
        user_id: user(person.login).await?.id,
        identity_id: person.login,
        linked_at: laravel::now(),
    })
    .await?;

    Ok(page)
}

/// The tool's result as `login` calls it: `structuredContent`, or `Err` with the refusal.
async fn tool(app: &Application, login: &'static str, name: &str, arguments: Value) -> Result<Value, String> {
    let _jot = client::fake()
        .with(
            "https://jot.moyn.dev/_api/auth/automation-token",
            json!({"access_token": "jot-access"}),
        )
        .with("https://jot.moyn.dev/_api/whoami", json!({"id": login}))
        .prevent_stray_requests();
    let rpc = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let answer = post(app, &format!("jot-mcp-{login}"), "/mcp", rpc)
        .await
        .assert_ok()
        .json();
    match answer["result"]["isError"].as_bool() {
        Some(false) => Ok(answer["result"]["structuredContent"].clone()),
        _ => Err(answer.to_string()),
    }
}

async fn ok(app: &Application, login: &'static str, name: &str, arguments: Value) -> Value {
    tool(app, login, name, arguments)
        .await
        .unwrap_or_else(|refused| panic!("{name}: {refused}"))
}

/// Lena's two deleted Boxes, B-70 shared and B-90 hers alone, each holding the given sessions.
async fn lenas_archives(disk: &FakeDisk, seventy: &[u8], ninety: &[u8]) -> laravel::Result<(Archive, Archive)> {
    let mut shared = deleted_archive("lena", "kitchen", 7).await?;
    update!(shared { box_id: Some(70_u64) }).await?;
    keep(disk, &mut shared, seventy).await?;
    let mut alone = deleted_archive("lena", "kitchen", 9).await?;
    update!(alone {
        launcher_alone: true,
        box_id: Some(90_u64)
    })
    .await?;
    keep(disk, &mut alone, ninety).await?;
    index::run(50).await?;

    Ok((shared, alone))
}

fn claude_with(prompt: &str) -> Vec<u8> {
    let line = json!({"type": "user", "timestamp": "2026-12-16T09:00:00Z", "message": {"content": prompt}});
    tar_of(&[(CLAUDE_PATH, format!("{line}\n").into_bytes())])
}

/// The web session page's transcript part from `from`.
async fn web_chunk(app: &Application, who: &TestResponse, id: u64, from: u64) -> Value {
    let page = app
        .get(format!("/stats/sessions/{id}?from={from}"))
        .with_cookies_from(who)
        .await;
    page.assert_ok();
    page.assert_inertia().prop("chunk").expect("chunk").clone()
}

/// Reads a session through MCP from its first byte to its end, checking each part against the
/// web's part from the same offset, and answers every entry.
async fn page_through(app: &Application, who: &TestResponse, read: &Value, id: u64) -> Vec<Value> {
    let mut from = 0;
    let mut entries = Vec::new();
    loop {
        let mut arguments = read.clone();
        arguments["from"] = json!(from);
        let answer = ok(app, "lena", "read_session", arguments).await;
        let chunk = &answer["chunk"];
        assert_eq!(*chunk, web_chunk(app, who, id, from).await, "{read} from {from}");
        entries.extend(chunk["entries"].as_array().unwrap().iter().cloned());
        if chunk["done"] == true {
            assert_eq!(chunk["to"], chunk["size"]);
            return entries;
        }
        assert!(chunk["to"].as_u64().unwrap() > from, "each part goes on");
        from = chunk["to"].as_u64().unwrap();
    }
}

#[laravel::test(app = simulated_app)]
async fn an_agent_lists_and_pages_every_agents_session_of_a_deleted_box_as_the_web_shows_it(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let filler = "x".repeat(10_000);
    let mut long = String::new();
    for n in 0..150 {
        let line = json!({"type": "user", "timestamp": "2026-12-16T09:00:00Z", "message": {"content": format!("prompt {n} {filler}")}});
        long.push_str(&format!("{line}\n"));
    }
    let (shared, alone) = lenas_archives(
        &disk,
        &every_native_agent().await,
        &tar_of(&[(CLAUDE_PATH, long.into_bytes())]),
    )
    .await?;
    let processes = process::fake().prevent_stray_processes();

    let listed = ok(&app, "lena", "list_sessions", json!({"box": "B-70"})).await;
    assert_eq!(listed["box"], format!("A-{}", shared.id));
    assert_eq!(listed["state"], "deleted");
    assert_eq!(listed["indexed"], "indexed");
    assert_eq!(
        listed,
        ok(
            &app,
            "lena",
            "list_sessions",
            json!({"box": format!("A-{}", shared.id)})
        )
        .await
    );
    assert_eq!(
        listed,
        ok(&app, "lena", "list_sessions", json!({"box": "lena-kitchen-7"})).await
    );
    let rows = listed["sessions"].as_array().unwrap();
    let mut agents: Vec<&str> = rows.iter().map(|row| row["agent"].as_str().unwrap()).collect();
    agents.sort_unstable();
    assert_eq!(agents, ["agy", "claude", "claude", "codex", "t3", "t3"]);

    for row in rows {
        let read = &row["read"];
        assert_eq!(read["box"], format!("A-{}", shared.id));
        let entries = page_through(&app, &lena, read, row["id"].as_u64().unwrap()).await;
        assert!(!entries.is_empty(), "{read}");
        let tail = ok(&app, "lena", "read_session", read.clone()).await;
        assert_eq!(tail["chunk"]["to"], tail["chunk"]["size"], "{read}");
        assert_eq!(
            tail["chunk"]["entries"].as_array().unwrap(),
            &entries,
            "a short session's tail is all of it"
        );
    }

    // A session longer than one part: from the first byte to the end, and its tail.
    let long_session = &ok(&app, "lena", "list_sessions", json!({"box": "B-90"})).await["sessions"][0];
    let entries = page_through(&app, &lena, &long_session["read"], long_session["id"].as_u64().unwrap()).await;
    assert_eq!(entries.len(), 150);
    assert!(entries[0]["text"].as_str().unwrap().starts_with("prompt 0 "));
    let tail = ok(&app, "lena", "read_session", long_session["read"].clone()).await["chunk"].clone();
    assert!(tail["from"].as_u64().unwrap() > 0, "{}", tail["from"]);
    assert_eq!(tail["to"], tail["size"]);
    let tail_entries = tail["entries"].as_array().unwrap();
    assert!(!tail_entries.is_empty() && tail_entries.len() < entries.len());
    assert_eq!(tail_entries[..], entries[entries.len() - tail_entries.len()..]);
    assert_eq!(
        alone.id,
        long_session["read"]["box"].as_str().unwrap()[2..]
            .parse::<u64>()
            .unwrap()
    );

    let prompts = ok(
        &app,
        "lena",
        "session_prompts",
        rows.iter().find(|row| row["read"]["session"] == "s-1").unwrap()["read"].clone(),
    )
    .await;
    assert_eq!(
        prompts["prompts"][0]["text"],
        "Fix the failing test\nand open a pull request"
    );
    assert_eq!(prompts["prompts"][1]["text"], "Thanks, now merge it.");
    processes.assert_nothing_ran();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_stored_secret_is_redacted_in_every_archived_read(app: Application) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let admin = app::models::User::factory().create().await?;
    app::actions::repository_secrets::set(
        &app::testing::repository("moyn-dev/kitchen"),
        &app::actions::launch::SecretName::parse("DEPLOY").unwrap(),
        SECRET,
        &admin,
    )
    .await?;
    let (shared, _) = lenas_archives(
        &disk,
        &claude_with(&format!("Deploy with {SECRET} today")),
        &claude_with("nothing"),
    )
    .await?;
    let read = json!({"box": format!("A-{}", shared.id), "session": "s-1"});

    let session = AgentSession::first_where(AgentSession::archive_id.eq(shared.id))
        .await?
        .expect("indexed");
    let chunk = ok(&app, "lena", "read_session", read.clone()).await;
    assert_eq!(chunk["chunk"], web_chunk(&app, &lena, session.id, 0).await);
    for answer in [
        chunk,
        ok(&app, "lena", "session_prompts", read.clone()).await,
        ok(&app, "lena", "search_sessions", json!({"q": "Deploy"})).await,
        ok(&app, "lena", "session_export", json!({"q": "Deploy"})).await,
    ] {
        let text = answer.to_string();
        assert!(!text.contains(SECRET) && text.contains("[secret]"), "{text}");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn another_launchers_private_archive_is_invisible_through_every_session_tool(
    app: Application,
) -> laravel::Result<()> {
    signed_in(&app, &lena()).await?;
    signed_in(&app, &bob()).await?;
    signed_in(&app, &carol()).await?;
    let disk = storage::fake("local")?;
    let (shared, alone) = lenas_archives(
        &disk,
        &claude_with("Shared work on the parser"),
        &claude_with("Private work on the parser"),
    )
    .await?;

    let private = json!({"box": format!("A-{}", alone.id), "session": "s-1"});
    for (name, arguments) in [
        ("list_sessions", json!({"box": "B-90"})),
        ("list_sessions", json!({"box": format!("A-{}", alone.id)})),
        ("list_sessions", json!({"box": "lena-kitchen-9"})),
        ("read_session", private.clone()),
        ("read_session", json!({"box": "B-90", "session": "s-1", "from": 0})),
        ("session_prompts", private.clone()),
    ] {
        let refused = tool(&app, "bob", name, arguments.clone()).await.expect_err(name);
        assert!(refused.contains("No such item"), "{name} {arguments}: {refused}");
        assert!(tool(&app, "carol", name, arguments).await.is_err());
    }
    for search in [json!({}), json!({"q": "Private"}), json!({"box": "B-90"})] {
        let found = ok(&app, "bob", "search_sessions", search.clone()).await;
        assert!(!found.to_string().contains("Private"), "{search}: {found}");
        let export = ok(&app, "bob", "session_export", search).await;
        assert!(!export.to_string().contains("Private"));
    }
    assert_eq!(ok(&app, "carol", "search_sessions", json!({})).await["total"], 0);

    // A reader of the repository sees the shared one.
    let shared_read = json!({"box": format!("A-{}", shared.id), "session": "s-1"});
    assert_eq!(
        ok(&app, "bob", "list_sessions", json!({"box": "B-70"})).await["sessions"][0]["read"],
        {
            let mut read = shared_read.clone();
            read["agent"] = json!("claude");
            read
        }
    );
    let found = ok(&app, "bob", "search_sessions", json!({"q": "parser"})).await;
    assert_eq!(found["total"], 1);
    let read = found["sessions"][0]["read"].clone();
    assert!(
        ok(&app, "bob", "read_session", read.clone())
            .await
            .to_string()
            .contains("Shared work")
    );
    assert_eq!(
        ok(&app, "bob", "session_prompts", read).await["prompts"][0]["text"],
        "Shared work on the parser"
    );
    let export = ok(&app, "bob", "session_export", json!({})).await;
    assert_eq!(export["sessions"], 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn search_sessions_finds_what_the_statistics_page_lists_for_the_same_person(
    app: Application,
) -> laravel::Result<()> {
    let lena = signed_in(&app, &lena()).await?;
    let bob = signed_in(&app, &bob()).await?;
    let disk = storage::fake("local")?;
    lenas_archives(&disk, &every_native_agent().await, &claude_with("Another failing day")).await?;

    let ids = |listing: &Value| -> Vec<u64> {
        listing["sessions"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| row["id"].as_u64().unwrap())
            .collect()
    };
    for (page, login) in [(&lena, "lena"), (&bob, "bob")] {
        for (query, arguments) in [
            ("", json!({})),
            ("?agent=codex", json!({"agent": "codex"})),
            ("?agent=agy", json!({"agent": "agy"})),
            ("?agent=t3", json!({"agent": "t3"})),
            ("?repo=moyn-dev/kitchen", json!({"repo": "moyn-dev/kitchen"})),
            ("?q=failing", json!({"q": "failing"})),
            ("?errors=yes", json!({"errors": "yes"})),
            (
                "?errors=no&sort=tokens&dir=asc",
                json!({"errors": "no", "sort": "tokens", "dir": "asc"}),
            ),
            ("?box=B-90", json!({"box": "B-90"})),
            ("?min_tokens=30000", json!({"min_tokens": 30000})),
            ("?min_cost=0.4", json!({"min_cost": 0.4})),
            (
                "?from=2026-12-16&to=2026-12-16",
                json!({"from": "2026-12-16", "to": "2026-12-16"}),
            ),
            (
                "?launcher=lena&outcome=commit",
                json!({"launcher": "lena", "outcome": "commit"}),
            ),
        ] {
            let web = app.get(format!("/stats{query}")).with_cookies_from(page).await;
            web.assert_ok();
            let listing = web.assert_inertia().prop("sessions").expect("sessions").clone();
            let found = ok(&app, login, "search_sessions", arguments).await;
            assert_eq!(ids(&found), ids(&listing), "{login} {query}");
            assert_eq!(found["total"], listing["total"], "{login} {query}");
        }
    }
    assert_eq!(ok(&app, "lena", "search_sessions", json!({})).await["total"], 7);
    assert_eq!(ok(&app, "bob", "search_sessions", json!({})).await["total"], 6);
    for wrong in [
        json!({"from": "yesterday"}),
        json!({"min_cost": -1}),
        json!({"page": 0}),
    ] {
        assert!(tool(&app, "lena", "search_sessions", wrong).await.is_err());
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_whose_machine_is_gone_is_read_from_its_archive(app: Application) -> laravel::Result<()> {
    signed_in(&app, &lena()).await?;
    let disk = storage::fake("local")?;
    let (record, _) = launched_box("lena", "kitchen", 5).await?;
    let mut archive = deleted_archive("lena", "kitchen", 5).await?;
    update!(archive {
        box_id: Some(record.id),
        lost: true
    })
    .await?;
    keep(&disk, &mut archive, &claude_with("Lost but kept")).await?;
    index::run(10).await?;
    let _processes = process::fake()
        .with("sc ls --json *", json!({"listings":[{"entries":[]}]}).to_string())
        .prevent_stray_processes();

    let listed = ok(
        &app,
        "lena",
        "list_sessions",
        json!({"box": format!("B-{}", record.id)}),
    )
    .await;
    assert_eq!(listed["box"], format!("A-{}", archive.id));
    let read = ok(
        &app,
        "lena",
        "read_session",
        json!({"box": "lena-kitchen-5", "session": "s-1", "from": 0}),
    )
    .await;
    assert_eq!(read["chunk"]["entries"][0]["text"], "Lost but kept");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_tool_list_tells_an_agent_it_reaches_archived_sessions(app: Application) -> laravel::Result<()> {
    signed_in(&app, &lena()).await?;
    let _jot = support::jot::identities(["lena"]);
    let list = post(
        &app,
        "jot-mcp-lena",
        "/mcp",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await
    .assert_ok()
    .json();
    let tools = list["result"]["tools"].as_array().unwrap();
    for name in [
        "list_sessions",
        "read_session",
        "search_sessions",
        "session_prompts",
        "session_export",
    ] {
        let tool = tools.iter().find(|tool| tool["name"] == name).expect(name);
        let description = tool["description"].as_str().unwrap();
        assert!(
            description.contains("archived") && description.contains("deleted Box"),
            "{name}: {description}"
        );
    }
    let search = tools.iter().find(|tool| tool["name"] == "search_sessions").unwrap();
    let properties = &search["inputSchema"]["properties"];
    assert_eq!(properties["min_tokens"]["type"], "integer");
    assert_eq!(properties["min_cost"]["type"], "number");
    assert_eq!(properties["from"]["format"], "date");
    assert_eq!(properties["agent"]["enum"], json!(["claude", "codex", "agy", "t3"]));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn asking_for_a_t3_read_of_a_box_one_cannot_see_says_no_more_than_any_other_read(
    app: Application,
) -> laravel::Result<()> {
    signed_in(&app, &lena()).await?;
    signed_in(&app, &carol()).await?;
    launched_box("lena", "kitchen", 5).await?;

    for typed in ["lena-kitchen-5", "lena-kitchen-6"] {
        let refused = tool(
            &app,
            "carol",
            "read_session",
            json!({"box": typed, "session": "s-1", "agent": "t3"}),
        )
        .await
        .expect_err(typed);
        assert!(refused.contains("No such item"), "{typed}: {refused}");
    }

    Ok(())
}
