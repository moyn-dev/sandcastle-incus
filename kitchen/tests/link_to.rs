//! A Box's Link to at its Launch (ADR-0009, decision 21): the launch page, the header's field,
//! `/api/cli/launches` and MCP `launch_box`. A name is looked up among the caller's own
//! Workstations alone.

mod support;

use app::actions::jot;
use app::actions::workstations::{Access, LinkChoice, RuleScope};
use app::models::{BoxRecord, SecretHash, User, Workstation, WorkstationRule};
use laravel::model::create;
use laravel::queue;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;

fn bob() -> Person {
    Person::new("bob")
        .writes("moyn-dev/kitchen")
        .issues("moyn-dev/kitchen#1,moyn-dev/kitchen#2,moyn-dev/kitchen#3,moyn-dev/kitchen#4,moyn-dev/kitchen#7")
}

async fn workstation(user: &User, name: &str) -> laravel::Result<Workstation> {
    create!(Workstation {
        user_id: user.id,
        name: name,
        key_hash: SecretHash(sha256(name)),
        access: Access::Auto,
        hostname: name,
        t3_version: "0.1.17",
        source_ip: "100.64.0.9",
        created_at: laravel::now(),
    })
    .await
}

async fn rule(user: &User, scope: RuleScope, subject: &str, to: &Workstation) -> laravel::Result<()> {
    create!(WorkstationRule {
        user_id: user.id,
        scope: scope,
        subject: subject,
        workstation_id: to.id,
    })
    .await?;
    Ok(())
}

async fn choice_of(machine: &str) -> laravel::Result<Option<LinkChoice>> {
    Ok(BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .map(|record| record.link_to()))
}

#[laravel::test(app = simulated_app)]
async fn the_launch_page_offers_link_to_and_automatic_follows_the_rules(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let bob = user("bob").await?;
    let laptop = workstation(&bob, "laptop").await?;
    let home = workstation(&bob, "home").await?;
    let page = || app.get("/moyn-dev/kitchen/issues/7").with_cookies_from(&browser);

    let shown = page().await;
    shown
        .assert_ok()
        .assert_inertia()
        .component("Launch/Show")
        .equals("link_to.choice", "auto")
        .equals("link_to.automatic", json!(null))
        .equals(
            "link_to.workstations",
            json!([{ "id": format!("W-{}", laptop.id), "name": "laptop" }, { "id": format!("W-{}", home.id), "name": "home" }]),
        )
        .has_count("workstations", 2);
    assert!(!shown.text().contains(&sha256("laptop")), "no hash in the props");

    rule(&bob, RuleScope::EverythingElse, "", &home).await?;
    page().await.assert_inertia().equals("link_to.automatic", "home");
    rule(&bob, RuleScope::Owner, "moyn-dev", &laptop).await?;
    page().await.assert_inertia().equals("link_to.automatic", "laptop");
    rule(&bob, RuleScope::Repository, "moyn-dev/other", &home).await?;
    page()
        .await
        .assert_inertia()
        .equals("link_to.automatic", "laptop")
        .equals("link_to.choice", "auto");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_launch_page_and_the_header_store_link_to_and_refuse_another_persons_workstation(
    app: Application,
) -> laravel::Result<()> {
    let _queue = queue::fake();
    let machines = Machines::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let bob_user = user("bob").await?;
    let laptop = workstation(&bob_user, "laptop").await?;
    sign_in(&app, &Person::new("ada")).await;
    workstation(&user("ada").await?, "adas").await?;

    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&browser)
        .json(json!({ "link_to": "laptop" }))
        .await
        .assert_redirect();
    assert_eq!(
        choice_of("bob-kitchen-7").await?,
        Some(LinkChoice::Workstation(laptop.workstation_id()))
    );

    let header = |link_to: Option<&'static str>, url: &'static str| {
        let app = &app;
        async move {
            let browser = sign_in(app, &bob()).await;
            let mut body = json!({ "url": url, "return": "/" });
            if let Some(link_to) = link_to {
                body["link_to"] = link_to.into();
            }
            app.post("/launches").with_cookies_from(&browser).json(body).await
        }
    };
    header(Some("none"), "moyn-dev/kitchen#1").await.assert_redirect_to("/");
    assert_eq!(choice_of("bob-kitchen-1").await?, Some(LinkChoice::DontLink));
    header(None, "moyn-dev/kitchen#2").await.assert_redirect_to("/");
    assert_eq!(choice_of("bob-kitchen-2").await?, Some(LinkChoice::Automatic));
    header(Some("adas"), "moyn-dev/kitchen#3")
        .await
        .assert_invalid(&["link_to"]);
    assert_eq!(choice_of("bob-kitchen-3").await?, None, "no Box is made");

    let browser = sign_in(&app, &bob()).await;
    app.post("/moyn-dev/kitchen/issues/4")
        .with_cookies_from(&browser)
        .json(json!({ "link_to": "W-999" }))
        .await
        .assert_invalid(&["link_to"]);
    assert_eq!(choice_of("bob-kitchen-4").await?, None);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn cli_launches_take_link_to_among_the_callers_own_workstations(app: Application) -> laravel::Result<()> {
    let _queue = queue::fake();
    let machines = Machines::default();
    let _processes = launch_project(&machines).prevent_stray_processes();
    let token = cli_token(&app, &bob()).await;
    let laptop = workstation(&user("bob").await?, "laptop").await?;
    sign_in(&app, &Person::new("ada")).await;
    workstation(&user("ada").await?, "adas").await?;
    let launch = |target: &'static str, link_to: Option<&'static str>| {
        let (app, token) = (&app, &token);
        async move {
            let mut body = json!({ "target": target });
            if let Some(link_to) = link_to {
                body["link_to"] = link_to.into();
            }
            post(app, token, "/api/cli/launches", body).await
        }
    };

    launch("moyn-dev/kitchen#1", Some("auto")).await.assert_status(202);
    assert_eq!(choice_of("bob-kitchen-1").await?, Some(LinkChoice::Automatic));
    launch("moyn-dev/kitchen#2", Some("none")).await.assert_status(202);
    assert_eq!(choice_of("bob-kitchen-2").await?, Some(LinkChoice::DontLink));
    launch("moyn-dev/kitchen#3", Some("laptop")).await.assert_status(202);
    assert_eq!(
        choice_of("bob-kitchen-3").await?,
        Some(LinkChoice::Workstation(laptop.workstation_id()))
    );

    for refused in ["no-such-machine", "adas"] {
        let answer = launch("moyn-dev/kitchen#4", Some(refused)).await;
        answer.assert_status(422);
        assert_eq!(answer.json()["field"], "link_to", "{refused}");
        assert_eq!(choice_of("bob-kitchen-4").await?, None, "{refused}: no Box is made");
    }

    // A Box that is launching already takes the choice without a second Launch.
    let again = launch("moyn-dev/kitchen#3", Some("none")).await;
    assert_eq!(again.json()["started"], false);
    assert_eq!(choice_of("bob-kitchen-3").await?, Some(LinkChoice::DontLink));
    launch("moyn-dev/kitchen#3", None).await;
    assert_eq!(
        choice_of("bob-kitchen-3").await?,
        Some(LinkChoice::DontLink),
        "without link_to it stays"
    );

    Ok(())
}

async fn call(app: &Application, arguments: Value) -> Value {
    post(
        app,
        "mcp-test-bearer",
        "/mcp",
        json!({"jsonrpc":"2.0","id":"1","method":"tools/call","params":{"name":"launch_box","arguments":arguments}}),
    )
    .await
    .assert_ok()
    .json()
}

#[laravel::test(app = simulated_app)]
async fn mcp_launch_box_takes_link_to(app: Application) -> laravel::Result<()> {
    let _jot = support::jot::identities(["bob"; 8]);
    sign_in(&app, &bob()).await;
    let bob_user = user("bob").await?;
    jot::set(&bob_user, "box-test-bearer").await?.unwrap();
    let laptop = workstation(&bob_user, "laptop").await?;
    let _queue = queue::fake();
    let machines = Machines::default();
    let _processes = launch_project(&machines).prevent_stray_processes();

    let tools = post(
        &app,
        "mcp-test-bearer",
        "/mcp",
        json!({"jsonrpc":"2.0","id":"1","method":"tools/list","params":{}}),
    )
    .await
    .json();
    let launch_box = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "launch_box")
        .unwrap()
        .clone();
    assert_eq!(launch_box["inputSchema"]["properties"]["link_to"]["type"], "string");
    assert!(launch_box["description"].as_str().unwrap().contains("link_to"));

    let launched = call(&app, json!({ "target": "moyn-dev/kitchen#1", "link_to": "laptop" })).await;
    assert_eq!(launched["result"]["isError"], false, "{launched}");
    assert_eq!(
        choice_of("bob-kitchen-1").await?,
        Some(LinkChoice::Workstation(laptop.workstation_id()))
    );

    let refused = call(&app, json!({ "target": "moyn-dev/kitchen#2", "link_to": "nope" })).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused.to_string().contains("link_to"), "{refused}");
    assert_eq!(choice_of("bob-kitchen-2").await?, None);

    let plain = call(&app, json!({ "target": "moyn-dev/kitchen#2" })).await;
    assert_eq!(plain["result"]["isError"], false, "{plain}");
    assert_eq!(choice_of("bob-kitchen-2").await?, Some(LinkChoice::Automatic));

    Ok(())
}

/// A relaunch whose Link to differs from the Box's choice queues the Box's reconcile, as the
/// card's choice does (decision 15): the Workstation the Box left loses its session there.
#[laravel::test(app = simulated_app)]
async fn a_relaunch_with_another_choice_ends_the_old_workstations_link(app: Application) -> laravel::Result<()> {
    use app::jobs::{LaunchBox, ReconcileWorkstationLinks};
    use support::workstations::{Project, choose, pairing, workstation_of};

    let queue = queue::fake().except::<ReconcileWorkstationLinks>();
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, laptop) = workstation_of(&app, &browser, "auto").await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let record = choose(&record, &laptop).await;
    project.run("bob-kitchen-7");
    pairing(&app, &key, &record, false).await.assert_ok();
    project.redeem("bob-kitchen-7", "link-session");
    app.travel(3.minutes());
    project.advance(180);

    let browser = sign_in(&app, &bob()).await;
    app.post("/moyn-dev/kitchen/issues/7")
        .with_cookies_from(&browser)
        .json(json!({ "link_to": "none" }))
        .await
        .assert_redirect();

    queue.assert_pushed::<LaunchBox>();
    assert_eq!(choice_of("bob-kitchen-7").await?, Some(LinkChoice::DontLink));
    assert_eq!(project.t3("bob-kitchen-7").revoked_sessions, ["link-session"]);

    Ok(())
}
