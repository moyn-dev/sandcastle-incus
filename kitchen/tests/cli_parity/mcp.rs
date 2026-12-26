use app::actions::github;
use app::models::JotIdentity;
use laravel::http::client;
use laravel::model::create;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

use super::support::cli::*;
use super::{Call, Outcome, REPO, Who, call_api, parity_app};

const SESSION: &str = "5f0c1d2e-aaaa-bbbb-cccc-0123456789ab";

async fn link(viewer: &app::models::User) -> laravel::Result<client::HttpFake> {
    create!(JotIdentity {
        user_id: viewer.id,
        identity_id: viewer.login.as_str(),
        linked_at: laravel::now(),
    })
    .await?;
    Ok(client::fake()
        .with(
            "jot.moyn.dev/_api/auth/automation-token",
            json!({"access_token":"access"}),
        )
        .with("jot.moyn.dev/_api/whoami", json!({"id":viewer.login.as_str()}))
        .prevent_stray_requests())
}

async fn tool(app: &Application, bearer: &str, name: &str, args: Value) -> Value {
    let rpc = json!({
        "jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": name, "arguments": args}
    });
    let answer = post(app, bearer, "/mcp", rpc).await.assert_ok().json();
    assert!(answer["result"]["isError"].is_boolean(), "{name}: {answer}");
    answer["result"].clone()
}

#[laravel::test(app = parity_app)]
async fn mcp_and_cli_allow_and_refuse_the_same_people(app: Application) -> laravel::Result<()> {
    let machines = Machines::default();
    let _processes = launch_project(&machines)
        .with("sc connect -q * -- *bash -s*", include_str!("../fixtures/t3-unused.txt"))
        .with(
            "sc connect -q * -- *sort -k3,3nr*",
            format!("claude 120 1765000000 -home-dev-kitchen/{SESSION}.jsonl\n"),
        )
        .with("sc connect -q * -- *stat -c*", "0 0\n")
        .with(
            "sc connect -q *box.sh pair*",
            "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=parity\nApp link: t3code://pair?token=parity\n",
        )
        .prevent_stray_processes();
    let _held = laravel::queue::fake();
    let disk = laravel::storage::fake("local")?;
    let mut allowed = std::collections::BTreeSet::new();
    for (index, who) in Who::ALL.into_iter().enumerate() {
        let person = who.person().issues("moyn-dev/kitchen#9001,moyn-dev/kitchen#9002");
        let cli = cli_token(&app, &person).await;
        // A deleted Box of the launcher's, its one session indexed (#519).
        let mut archive = deleted_archive("lena", REPO, 500 + index as u64).await?;
        let tar = zstd::decode_all(&packed_archive(SESSION)[..])?;
        super::support::sessions::keep(&disk, &mut archive, &tar).await?;
        app::actions::agent_sessions::index::run(10).await?;
        let (handle, archived) = (format!("A-{}", archive.id), format!("/api/cli/archives/{}", archive.id));
        let viewer = user(person.login).await?;
        if who == Who::Grantless {
            drop_grant(&cli).await?;
            github::forget_newest_token(&viewer);
        }
        let bearer = format!("jot-automation-parity-{}", person.login);
        let _http = link(&viewer).await?;

        let mut names = Vec::new();
        // Mutations get separate subjects, so the first call can't make the second busy.
        for n in 1..=4 {
            let (record, job) = launched_box("lena", REPO, index as u64 * 10 + n).await?;
            machines.lock().unwrap().push(record.machine.clone());
            names.push((record.machine, job.id));
        }
        let (machine, job) = &names[0];
        let path = format!("/api/cli/boxes/{machine}");
        if who == Who::Launcher {
            let wrong = json!({"box":machine,"confirm":names[1].0});
            assert_eq!(tool(&app, &bearer, "delete_box", wrong).await["isError"], true);
        }
        let cases = [
            ("whoami", json!({}), Call::get("/api/cli/me")),
            ("list_boxes", json!({}), Call::get("/api/cli/boxes")),
            (
                "list_boxes",
                json!({"view":"others"}),
                Call::get("/api/cli/boxes?view=others"),
            ),
            (
                "pair_link",
                json!({"box":machine}),
                Call::post(format!("{path}/pairing")),
            ),
            ("box_status", json!({"box":machine}), Call::get(&path)),
            ("tool_versions", json!({}), Call::get("/api/cli/tools")),
            (
                "tool_versions",
                json!({"boxes":"others"}),
                Call::get("/api/cli/tools?boxes=others"),
            ),
            (
                "job_log",
                json!({"job":job,"after":0}),
                Call::get(format!("/api/cli/jobs/{job}?after=0")),
            ),
            (
                "list_sessions",
                json!({"box":machine}),
                Call::get(format!("{path}/sessions")),
            ),
            (
                "read_session",
                json!({"box":machine,"session":SESSION,"from":0}),
                Call::get(format!("{path}/sessions/{SESSION}?from=0")),
            ),
            ("list_sessions", json!({"box":handle}), Call::get(&archived)),
            (
                "read_session",
                json!({"box":handle,"session":SESSION,"from":0}),
                Call::get(format!("{archived}/sessions/{SESSION}")),
            ),
            (
                "session_prompts",
                json!({"box":handle,"session":SESSION}),
                Call::get(format!("{archived}/sessions/{SESSION}")),
            ),
            (
                "launch_box",
                json!({"target":"kitchen#9001"}),
                Call::post("/api/cli/launches").with(json!({"target":"kitchen#9002"})),
            ),
            (
                "preview_link",
                json!({"url":"not a link"}),
                Call::post("/api/cli/links").with(json!({"url":"not a link"})),
            ),
            (
                "stop_box",
                json!({"box":names[1].0}),
                Call::post(format!("{path}/stop")),
            ),
            (
                "delete_box",
                json!({"box":names[2].0,"confirm":names[2].0}),
                Call::delete(format!("/api/cli/boxes/{}", names[3].0)),
            ),
        ];
        for (name, args, request) in cases {
            let api = call_api(&app, &cli, request).await;
            let response = tool(&app, &bearer, name, args).await;
            let refused = Outcome::of_api(&api) != Outcome::Allowed;
            assert_eq!(
                response["isError"],
                refused,
                "{who:?} {name}: CLI {}, MCP {response}",
                api.status()
            );
            if refused {
                continue;
            }
            allowed.insert(name);
            let result = &response["structuredContent"];
            match name {
                "list_boxes" | "tool_versions" => assert_eq!(result["boxes"], api.json()["boxes"]),
                "pair_link" => assert!(result["pairing_url"].as_str().unwrap().contains("token=parity")),
                "box_status" | "job_log" => assert!(!response.to_string().contains("token=parity")),
                "whoami" => assert_eq!(result["login"], person.login),
                _ => {}
            }
        }
    }
    assert_eq!(allowed.len(), 12, "tools with at least one success: {allowed:?}");
    Ok(())
}

#[laravel::test(app = parity_app)]
async fn follow_a_launch_without_its_pairing_links_and_leave_a_stopped_box_stopped(
    app: Application,
) -> laravel::Result<()> {
    let person = Who::Launcher.person().issues("moyn-dev/kitchen#7");
    sign_in(&app, &person).await;
    let _http = link(&user(person.login).await?).await?;
    let bearer = "jot-automation-parity-wait";
    let machines = Machines::default();
    let processes = launch_project(&machines).prevent_stray_processes();
    let launch = tool(&app, bearer, "launch_box", json!({"target":"kitchen#7","wait":true})).await;
    assert_eq!(launch["structuredContent"]["state"], "ready", "{launch}");
    let log = tool(
        &app,
        bearer,
        "job_log",
        json!({"job":launch["structuredContent"]["job"]}),
    )
    .await;
    assert_eq!(log["structuredContent"]["state"], "done", "{log}");
    assert!(log["structuredContent"].get("links").is_none());
    assert!(!log.to_string().contains("token=abc"));
    drop(processes);

    let listed = json!({"listings":[{"path":PROJECT,"level":"project","entries":[
        {"name":"lena-kitchen-7","kind":"machine","state":"stopped","privateIP":"10.0.0.5"}
    ]}]});
    let stopped = laravel::process::fake()
        .with("sc ls --json *", listed.to_string())
        .prevent_stray_processes();
    for (name, args) in [
        ("list_sessions", json!({"box":"lena-kitchen-7"})),
        ("read_session", json!({"box":"lena-kitchen-7","session":SESSION})),
    ] {
        let refusal = tool(&app, bearer, name, args).await;
        assert_eq!(refusal["isError"], true, "{refusal}");
        assert!(refusal["content"][0]["text"].as_str().unwrap().contains("stopped"));
    }
    assert!(stopped.ran().iter().all(|cmd| cmd.command().starts_with("sc ls ")));
    Ok(())
}
