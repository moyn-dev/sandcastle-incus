//! The T3 hub (#445): a person's chosen Box, which the Kitchen links their other Boxes into.

use app::models::{BoxRecord, HubAccess, T3Hub, User};
use laravel::model::create;
use laravel::process::{self, Invocation, ProcessFake};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};

const SIMULATE_TOKEN: &str = "e2e-shared-secret";
const PROJECT: &str = "/sc/acme/boxes";
const DOMAIN: &str = "boxes.example.dev";
const PAIRING_CODE: &str = "HubPairingCode1234567890";

fn simulated_app() -> Application {
    app::testing::configure()
        .with_envs([
            ("APP_URL", "https://kitchen.example.dev"),
            ("KITCHEN_GITHUB_ORG", "moyn-dev"),
            ("KITCHEN_SC_BIN", "sc"),
            ("KITCHEN_LAUNCH_PROJECT", PROJECT),
            ("KITCHEN_SIMULATE_GITHUB_TOKEN", SIMULATE_TOKEN),
        ])
        .create()
}

/// Bob reads `moyn-dev/kitchen`, Carol can write to it.
async fn sign_in(app: &Application, login: &str) -> TestResponse {
    let access = match login {
        "carol" => ("write", "moyn-dev/kitchen"),
        _ => ("read", "moyn-dev/kitchen"),
    };
    app.post("/auth/simulate")
        .form([
            ("token", SIMULATE_TOKEN),
            ("login", login),
            access,
            ("issues", "moyn-dev/kitchen#1,moyn-dev/kitchen#2,moyn-dev/kitchen#3"),
        ])
        .await
}

async fn launched(login: &str, number: u64) -> laravel::Result<BoxRecord> {
    let user = User::first_where(User::login.eq(login)).await?.expect("signed in");
    create!(BoxRecord {
        machine: format!("{login}-kitchen-{number}"),
        user_id: user.id,
        owner: "moyn-dev",
        repo: "kitchen",
        kind: "issues",
        number: number,
        branch: format!("issues/{number}"),
        title: format!("Issue {number}"),
        launched_at: laravel::now(),
    })
    .await
}

fn origin(machine: &str) -> String {
    format!("https://{machine}.{DOMAIN}")
}

/// Every Box runs with its HTTPS hostname, `stopped` names the ones that do not run.
fn listing(machines: &[&str], stopped: &[&str]) -> String {
    let entries: Vec<Value> = machines
        .iter()
        .map(|name| {
            json!({
                "name": name, "kind": "machine",
                "state": if stopped.contains(name) { "stopped" } else { "running" },
                "privateIP": "10.0.0.5",
                "publicHostnames": [format!("{name}.{DOMAIN}")],
                "defaultPort": 3773,
            })
        })
        .collect();
    json!({ "listings": [{ "path": PROJECT, "entries": entries }] }).to_string()
}

fn a_code() -> String {
    format!(
        "Pairing id: pair-1\nPairing URL: http://0.0.0.0:3773/pair#token={PAIRING_CODE}\nApp link: t3code://pair?token={PAIRING_CODE}\n"
    )
}

/// The hub's T3 links to `linked`.
fn hub_list(linked: &[(&str, &str)]) -> String {
    let links: Vec<Value> = linked
        .iter()
        .map(|(id, machine)| json!({ "environmentId": id, "urls": [origin(machine)], "status": "reachable", "lastError": null }))
        .collect();
    Value::Array(links).to_string()
}

fn boxes(machines: &[&str], stopped: &[&str], linked: &[(&str, &str)]) -> ProcessFake {
    process::fake()
        .with("sc ls --json *", listing(machines, stopped))
        .with("sc connect -q *box.sh pair*", a_code())
        .with("sc connect -q *t3 environment list --json*", hub_list(linked))
        .with(
            "sc connect -q *t3 environment link*",
            "Linked bob-kitchen-2.boxes.example.dev (env-2) with auto-accept-edits access, until 2027-01-16.\n",
        )
        .with(
            "sc connect -q *t3 environment unlink*",
            "Forgot bob-kitchen-2 and ended its session there\n",
        )
        .prevent_stray_processes()
}

fn commands(processes: &ProcessFake, part: &str) -> Vec<Invocation> {
    processes
        .ran()
        .into_iter()
        .filter(|process| process.command().contains(part))
        .collect()
}

async fn bobs_hub(number: u64, auto_link: bool) -> laravel::Result<BoxRecord> {
    let hub = launched("bob", number).await?;
    create!(T3Hub {
        user_id: hub.user_id,
        box_id: hub.id,
        auto_link: auto_link,
        access: HubAccess::ReadOnly,
    })
    .await?;
    Ok(hub)
}

#[laravel::test(app = simulated_app)]
async fn a_hub_goes_with_its_boxs_record(app: Application) -> laravel::Result<()> {
    sign_in(&app, "bob").await;
    let hub = launched("bob", 1).await?;
    let hub_row = create!(T3Hub {
        user_id: hub.user_id,
        box_id: hub.id,
    })
    .await?;
    assert!(hub_row.auto_link);
    assert_eq!(hub_row.access, HubAccess::AutoAcceptEdits);

    BoxRecord::query().filter(BoxRecord::id.eq(hub.id)).delete().await?;
    app.assert_database_count("t3_hubs", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_person_makes_one_of_their_own_boxes_their_hub_and_no_one_elses(app: Application) -> laravel::Result<()> {
    let _processes = boxes(
        &["bob-kitchen-1", "bob-kitchen-2", "carol-kitchen-3"],
        &["bob-kitchen-2"],
        &[],
    );
    let bob = sign_in(&app, "bob").await;
    sign_in(&app, "carol").await;
    launched("bob", 1).await?;
    launched("bob", 2).await?;
    launched("carol", 3).await?;

    app.get("/t3-hub")
        .with_cookies_from(&bob)
        .await
        .assert_ok()
        .assert_inertia()
        .component("T3Hub/Show")
        .equals("hub", Value::Null)
        .equals(
            "candidates",
            json!([{ "machine": "bob-kitchen-1", "label": "moyn-dev/kitchen #1" }]),
        )
        .etc();

    app.put("/t3-hub")
        .with_cookies_from(&bob)
        .form([("machine", "carol-kitchen-3"), ("access", "full_access")])
        .await
        .assert_invalid(&["machine"]);
    app.assert_database_count("t3_hubs", 0).await;

    app.put("/t3-hub")
        .with_cookies_from(&bob)
        .form([
            ("machine", "bob-kitchen-1"),
            ("auto_link", "on"),
            ("access", "full_access"),
        ])
        .await
        .assert_redirect_to("/t3-hub")
        .assert_session_has("status", "bob-kitchen-1 is your T3 hub.");
    let hub = T3Hub::query().first().await?.expect("a hub");
    assert!(hub.auto_link);
    assert_eq!(hub.access, HubAccess::FullAccess);

    // Saving again changes the one row.
    app.put("/t3-hub")
        .with_cookies_from(&bob)
        .form([("machine", "bob-kitchen-1"), ("access", "read_only")])
        .await
        .assert_redirect_to("/t3-hub");
    app.assert_database_count("t3_hubs", 1).await;
    let hub = T3Hub::query().first().await?.expect("a hub");
    assert!(!hub.auto_link);
    assert_eq!(hub.access, HubAccess::ReadOnly);

    let dashboard = app.get("/?view=mine").with_cookies_from(&bob).await;
    let rows = dashboard.assert_inertia().prop("boxes").expect("rows").clone();
    let hubs: Vec<&Value> = rows
        .as_array()
        .expect("a list")
        .iter()
        .filter(|row| row["t3_hub"] == json!(true))
        .map(|row| &row["machine"])
        .collect();
    assert_eq!(hubs, [&json!("bob-kitchen-1")]);

    app.delete("/t3-hub")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/t3-hub");
    app.assert_database_count("t3_hubs", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn linking_a_box_mints_a_code_on_it_and_hands_the_code_to_the_hub_on_stdin(
    app: Application,
) -> laravel::Result<()> {
    let processes = boxes(&["bob-kitchen-1", "bob-kitchen-2"], &[], &[]);
    let bob = sign_in(&app, "bob").await;
    bobs_hub(1, true).await?;
    launched("bob", 2).await?;

    let linked = app.post("/t3-hub/links/bob-kitchen-2").with_cookies_from(&bob).await;
    linked
        .assert_redirect_to("/t3-hub")
        .assert_session_has("status", "bob-kitchen-2 is linked into your T3 hub bob-kitchen-1.");

    let pairs = commands(&processes, "box.sh pair");
    assert_eq!(pairs.len(), 1);
    assert!(
        pairs[0].command().contains(&format!("{PROJECT}/bob-kitchen-2 -- "))
            && pairs[0].command().contains("box.sh pair '2m' 'T3 hub bob-kitchen-1'"),
        "{}",
        pairs[0].command()
    );
    let links = commands(&processes, "t3 environment link");
    assert_eq!(links.len(), 1);
    let link = &links[0];
    assert!(link.command().contains(&format!("{PROJECT}/bob-kitchen-1 -- ")));
    assert!(
        link.command()
            .contains("t3 environment link 'https://bob-kitchen-2.boxes.example.dev' --pairing-code")
            && link.command().contains("read-only"),
        "{}",
        link.command()
    );
    assert!(!link.command().contains(PAIRING_CODE));
    assert_eq!(link.input(), Some(format!("{PAIRING_CODE}\n").as_bytes()));

    // Nothing keeps the code: no job line, no page, no flash.
    app.assert_database_count("job_lines", 0).await;
    app.get("/t3-hub")
        .with_cookies_from(&linked)
        .await
        .assert_dont_see(PAIRING_CODE);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn no_one_links_a_box_they_cannot_reach(app: Application) -> laravel::Result<()> {
    let processes = boxes(&["bob-kitchen-1", "carol-kitchen-3"], &[], &[]);
    let bob = sign_in(&app, "bob").await;
    sign_in(&app, "carol").await;
    bobs_hub(1, true).await?;
    launched("carol", 3).await?;

    // Bob reads Carol's repository and cannot write to it.
    app.post("/t3-hub/links/carol-kitchen-3")
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    app.post("/t3-hub/links/nobody-kitchen-9")
        .with_cookies_from(&bob)
        .await
        .assert_not_found();
    assert!(commands(&processes, "box.sh pair").is_empty());
    assert!(commands(&processes, "environment link").is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_writer_links_another_persons_box_into_their_own_hub(app: Application) -> laravel::Result<()> {
    let processes = boxes(&["carol-kitchen-1", "bob-kitchen-2"], &[], &[]);
    sign_in(&app, "bob").await;
    let carol = sign_in(&app, "carol").await;
    let hub = launched("carol", 1).await?;
    create!(T3Hub {
        user_id: hub.user_id,
        box_id: hub.id,
    })
    .await?;
    launched("bob", 2).await?;

    app.post("/t3-hub/links/bob-kitchen-2")
        .with_cookies_from(&carol)
        .await
        .assert_session_has("status", "bob-kitchen-2 is linked into your T3 hub carol-kitchen-1.");
    assert_eq!(commands(&processes, "t3 environment link").len(), 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_page_shows_where_each_box_stands_and_unlinking_ends_the_link(app: Application) -> laravel::Result<()> {
    let processes = boxes(
        &["bob-kitchen-1", "bob-kitchen-2", "bob-kitchen-3"],
        &[],
        &[("env-2", "bob-kitchen-2")],
    );
    let bob = sign_in(&app, "bob").await;
    bobs_hub(1, true).await?;
    launched("bob", 2).await?;
    launched("bob", 3).await?;

    app.get("/t3-hub")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("hub.machine", json!("bob-kitchen-1"))
        .equals("boxes.0.machine", json!("bob-kitchen-3"))
        .equals("boxes.0.link", json!({ "state": "not_linked" }))
        .equals("boxes.1.machine", json!("bob-kitchen-2"))
        .equals("boxes.1.link", json!({ "state": "linked", "environment_id": "env-2" }))
        .equals("links_error", Value::Null)
        .etc();

    app.delete("/t3-hub/links/bob-kitchen-2")
        .with_cookies_from(&bob)
        .await
        .assert_session_has("status", "bob-kitchen-2 is unlinked from your T3 hub.");
    let unlinks = commands(&processes, "t3 environment unlink");
    assert_eq!(unlinks.len(), 1);
    assert!(unlinks[0].command().contains("t3 environment unlink 'env-2'"));

    // A Box the hub does not link to is left alone.
    app.delete("/t3-hub/links/bob-kitchen-3")
        .with_cookies_from(&bob)
        .await
        .assert_session_has("status", "bob-kitchen-3 was not linked into your T3 hub.");
    assert_eq!(commands(&processes, "t3 environment unlink").len(), 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn link_all_links_only_the_running_boxes_that_are_not_linked(app: Application) -> laravel::Result<()> {
    let processes = boxes(
        &["bob-kitchen-1", "bob-kitchen-2", "bob-kitchen-3", "bob-kitchen-4"],
        &["bob-kitchen-4"],
        &[("env-2", "bob-kitchen-2")],
    );
    let bob = sign_in(&app, "bob").await;
    bobs_hub(1, true).await?;
    for number in 2..=4 {
        launched("bob", number).await?;
    }

    app.post("/t3-hub/links")
        .with_cookies_from(&bob)
        .await
        .assert_session_has("status", "Linked 1 of your Boxes into bob-kitchen-1.");
    let pairs = commands(&processes, "box.sh pair");
    assert_eq!(pairs.len(), 1);
    assert!(pairs[0].command().contains("/bob-kitchen-3 -- "));

    Ok(())
}
