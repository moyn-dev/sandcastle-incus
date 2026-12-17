//! The T3 hub (#445): a person's chosen Box, which the Kitchen links their other Boxes into.

use std::sync::{Arc, Mutex};

use app::actions::t3_hub;
use app::actions::t3_hub_rows::{self, Attempt};
use app::models::{BoxRecord, HubAccess, Job, JobLine, JobState, T3Hub, User};
use laravel::model::{create, update};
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
        .with("sc connect -q *linkedEnvironmentsEnabled*", "already\n")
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

/// The T3 hub page once no row is pending: the actions answer at once and link in the background.
async fn settled(app: &Application, cookies: &TestResponse) -> TestResponse {
    for _ in 0..200 {
        let page = app.get("/t3-hub").with_cookies_from(cookies).await;
        let rows = page.assert_inertia().prop("boxes").cloned().unwrap_or_default();
        let pending = rows
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| matches!(row["attempt"]["state"].as_str(), Some("linking" | "unlinking")));
        if !pending {
            return page;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    panic!("a row of /t3-hub stayed pending");
}

/// What the Kitchen last did to `machine`'s row.
fn attempt_of(page: &TestResponse, machine: &str) -> Value {
    let rows = page.assert_inertia().prop("boxes").cloned().expect("rows");
    rows.as_array()
        .expect("a list")
        .iter()
        .find(|row| row["machine"] == machine)
        .map(|row| row["attempt"].clone())
        .unwrap_or_else(|| panic!("no row of {machine}"))
}

/// A Box only its launcher reaches: their personal jot.
async fn private_box(login: &str, number: u64) -> laravel::Result<BoxRecord> {
    let mut record = launched(login, number).await?;
    update!(record { personal_jot: true }).await?;
    Ok(record)
}

async fn bobs_hub(number: u64, auto_link: bool) -> laravel::Result<BoxRecord> {
    let hub = private_box("bob", number).await?;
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
        &["bob-kitchen-1", "bob-kitchen-2", "bob-kitchen-4", "carol-kitchen-3"],
        &["bob-kitchen-4"],
        &[],
    );
    let bob = sign_in(&app, "bob").await;
    sign_in(&app, "carol").await;
    private_box("bob", 1).await?;
    // Running, but the repository's writers reach it too.
    launched("bob", 2).await?;
    private_box("carol", 3).await?;
    private_box("bob", 4).await?;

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
    // A Box others reach would let them drive Bob's Boxes through it.
    app.put("/t3-hub")
        .with_cookies_from(&bob)
        .form([("machine", "bob-kitchen-2")])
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
        .assert_redirect_to("/t3-hub")
        .assert_session_has(
            "status",
            "You have no T3 hub now. Your Boxes are being unlinked from bob-kitchen-1.",
        );
    app.assert_database_count("t3_hubs", 0).await;

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_hub_that_others_reach_links_nothing_and_says_so(app: Application) -> laravel::Result<()> {
    let processes = boxes(&["bob-kitchen-1", "bob-kitchen-2"], &[], &[("env-2", "bob-kitchen-2")]);
    let bob = sign_in(&app, "bob").await;
    // A row from before the rule: its Box is shared with the repository's writers.
    let hub = launched("bob", 1).await?;
    create!(T3Hub {
        user_id: hub.user_id,
        box_id: hub.id,
    })
    .await?;
    launched("bob", 2).await?;
    let refusal = "bob-kitchen-1 is not yours alone, so your T3 hub links nothing. Choose a Box only you can reach, such as your personal jot.";

    app.get("/t3-hub")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("links_error", refusal)
        .equals("candidates", json!([]))
        .etc();
    app.post("/t3-hub/links/bob-kitchen-2")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/t3-hub");
    let page = settled(&app, &bob).await;
    assert_eq!(
        attempt_of(&page, "bob-kitchen-2"),
        json!({ "state": "failed", "message": refusal })
    );
    t3_hub::sweep().await?;
    assert!(commands(&processes, "box.sh pair").is_empty());
    assert!(commands(&processes, "t3 environment").is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn moving_the_hub_unlinks_the_persons_boxes_from_the_old_one(app: Application) -> laravel::Result<()> {
    let processes = boxes(
        &["bob-kitchen-1", "bob-kitchen-2", "bob-kitchen-4", "carol-kitchen-3"],
        &["bob-kitchen-4"],
        &[("env-2", "bob-kitchen-2"), ("env-3", "carol-kitchen-3")],
    );
    let bob = sign_in(&app, "bob").await;
    sign_in(&app, "carol").await;
    bobs_hub(1, true).await?;
    launched("bob", 2).await?;
    launched("carol", 3).await?;
    private_box("bob", 4).await?;

    app.put("/t3-hub")
        .with_cookies_from(&bob)
        .form([("machine", "bob-kitchen-4")])
        .await
        .assert_session_has(
            "status",
            "bob-kitchen-4 is your T3 hub. Your Boxes are being unlinked from bob-kitchen-1.",
        );
    settled(&app, &bob).await;
    for _ in 0..200 {
        if !commands(&processes, "t3 environment unlink").is_empty() {
            break;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    let unlinks = commands(&processes, "t3 environment unlink");
    assert_eq!(unlinks.len(), 1);
    assert!(unlinks[0].command().contains("/bob-kitchen-1 -- "));
    assert!(unlinks[0].command().contains("'env-2'"));

    // The new hub is stopped: it is not started to ask it, and the flash says so.
    app.delete("/t3-hub")
        .with_cookies_from(&bob)
        .await
        .assert_session_has(
            "status",
            "You have no T3 hub now. bob-kitchen-4 is not running. Its links to your Boxes stay on bob-kitchen-4 until it runs and you unlink them, or it is deleted.",
        );
    assert!(commands(&processes, "bob-kitchen-4 --").is_empty());
    assert_eq!(commands(&processes, "t3 environment unlink").len(), 1);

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
    linked.assert_redirect_to("/t3-hub").assert_session_missing("status");
    let page = settled(&app, &bob).await;
    assert_eq!(
        attempt_of(&page, "bob-kitchen-2"),
        json!({ "state": "done", "message": "Linked into bob-kitchen-1." })
    );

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

/// Bob's hub `bob-kitchen-1` and his Box `bob-kitchen-2`, both launched before #446: T3's linked
/// environments are off on both, and each Box answers the switch with `hub` and `spoke`.
fn launched_before_446(hub: impl Into<process::FakeHandler>, spoke: impl Into<process::FakeHandler>) -> ProcessFake {
    process::fake()
        .with("sc ls --json *", listing(&["bob-kitchen-1", "bob-kitchen-2"], &[]))
        .with(
            format!("sc connect -q {PROJECT}/bob-kitchen-1 -- *linkedEnvironmentsEnabled*").as_str(),
            hub,
        )
        .with(
            format!("sc connect -q {PROJECT}/bob-kitchen-2 -- *linkedEnvironmentsEnabled*").as_str(),
            spoke,
        )
        .with("sc connect -q *box.sh pair*", a_code())
        .with("sc connect -q *t3 environment list --json*", hub_list(&[]))
        .with(
            "sc connect -q *t3 environment link*",
            "Linked bob-kitchen-2.boxes.example.dev (env-2) with read-only access, until 2027-01-16.\n",
        )
        .prevent_stray_processes()
}

#[laravel::test(app = simulated_app)]
async fn a_link_turns_on_linked_environments_on_the_hub_and_the_box_first(app: Application) -> laravel::Result<()> {
    let processes = launched_before_446("on\n", "on\n");
    let bob = sign_in(&app, "bob").await;
    bobs_hub(1, true).await?;
    launched("bob", 2).await?;

    app.post("/t3-hub/links/bob-kitchen-2")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/t3-hub");
    let page = settled(&app, &bob).await;
    assert_eq!(
        attempt_of(&page, "bob-kitchen-2"),
        json!({ "state": "done", "message": "Linked into bob-kitchen-1." })
    );

    let order: Vec<String> = processes
        .ran()
        .iter()
        .map(|process| process.command())
        .filter(|command| command.starts_with("sc connect"))
        .map(|command| {
            let (target, script) = command.split_once(" -- ").unwrap_or_default();
            let step = if script.contains("linkedEnvironmentsEnabled") {
                "switch"
            } else if script.contains("box.sh pair") {
                "pair"
            } else if script.contains("t3 environment link") {
                "link"
            } else {
                "other"
            };
            format!("{step} {}", target.rsplit('/').next().unwrap_or_default())
        })
        .filter(|step| !step.starts_with("other"))
        .collect();
    assert_eq!(
        order,
        [
            "switch bob-kitchen-1",
            "switch bob-kitchen-2",
            "pair bob-kitchen-2",
            "link bob-kitchen-1"
        ]
    );
    // The switch is box.sh's own write: only when it is off, and the file stays T3's.
    let switch = &commands(&processes, "linkedEnvironmentsEnabled")[0];
    assert!(switch.command().contains(".linkedEnvironmentsEnabled == true"));
    assert!(switch.command().contains(".linkedEnvironmentsEnabled = true"));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_whose_linked_environments_stay_off_is_named_and_not_linked(app: Application) -> laravel::Result<()> {
    let processes = launched_before_446(
        "already\n",
        process::result()
            .exit_code(1)
            .output("/home/bob/.t3/userdata/settings.json is not a JSON object\n"),
    );
    let bob = sign_in(&app, "bob").await;
    bobs_hub(1, true).await?;
    launched("bob", 2).await?;

    app.post("/t3-hub/links/bob-kitchen-2")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/t3-hub");
    let page = settled(&app, &bob).await;
    assert_eq!(
        attempt_of(&page, "bob-kitchen-2"),
        json!({
            "state": "failed",
            "message": "T3's linked environments are off on bob-kitchen-2 and could not be turned on: /home/bob/.t3/userdata/settings.json is not a JSON object",
        })
    );
    assert!(commands(&processes, "box.sh pair").is_empty());
    assert!(commands(&processes, "t3 environment link").is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_hub_whose_linked_environments_stay_off_fails_every_row_of_link_all(app: Application) -> laravel::Result<()> {
    let processes = launched_before_446(process::result().exit_code(1).output("the Box has no jq\n"), "on\n");
    let bob = sign_in(&app, "bob").await;
    bobs_hub(1, true).await?;
    launched("bob", 2).await?;

    app.post("/t3-hub/links")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/t3-hub");
    let page = settled(&app, &bob).await;
    assert_eq!(
        attempt_of(&page, "bob-kitchen-2"),
        json!({
            "state": "failed",
            "message": "T3's linked environments are off on bob-kitchen-1 and could not be turned on: the Box has no jq",
        })
    );
    page.assert_inertia()
        .equals("progress.failed", json!(1))
        .equals("progress.pending", json!(0))
        .etc();
    assert!(commands(&processes, "box.sh pair").is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_row_is_pending_until_its_link_finishes_and_the_page_reloads_only_its_rows(
    app: Application,
) -> laravel::Result<()> {
    let _processes = boxes(&["bob-kitchen-1", "bob-kitchen-2"], &[], &[]);
    let bob = sign_in(&app, "bob").await;
    let hub = bobs_hub(1, true).await?;
    launched("bob", 2).await?;
    // A link under way, as the button leaves it before the background work ends.
    laravel::cache::put(
        &format!("t3-hub:attempt:{}:bob-kitchen-2", hub.user_id),
        &Attempt::Linking,
        1.minutes(),
    )
    .await?;

    let page = app.get("/t3-hub").with_cookies_from(&bob).await;
    page.assert_inertia()
        .equals("boxes.0.attempt", json!({ "state": "linking" }))
        .equals("boxes.0.link", json!({ "state": "not_linked" }))
        .etc();
    page.assert_inertia()
        .reload_only(&["boxes", "progress"])
        .await
        .has("boxes")
        .missing("candidates");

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
async fn a_writer_does_not_link_another_persons_box_into_their_hub(app: Application) -> laravel::Result<()> {
    let processes = boxes(&["carol-kitchen-1", "bob-kitchen-2"], &[], &[]);
    sign_in(&app, "bob").await;
    let carol = sign_in(&app, "carol").await;
    let hub = private_box("carol", 1).await?;
    create!(T3Hub {
        user_id: hub.user_id,
        box_id: hub.id,
    })
    .await?;
    launched("bob", 2).await?;

    // Carol reaches Bob's Box, but the sweep could not end the link when she no longer does.
    app.post("/t3-hub/links/bob-kitchen-2")
        .with_cookies_from(&carol)
        .await
        .assert_redirect_to("/t3-hub");
    let mut attempt = None;
    for _ in 0..200 {
        attempt = t3_hub_rows::attempts(hub.user_id, &["bob-kitchen-2"]).await?.remove(0);
        if attempt.as_ref().is_some_and(|attempt| !attempt.pending()) {
            break;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    assert_eq!(
        attempt,
        Some(Attempt::Failed {
            message: "bob-kitchen-2 is not your Box. Only your own Boxes link into your T3 hub.".into()
        })
    );
    assert!(commands(&processes, "box.sh pair").is_empty());
    assert!(commands(&processes, "t3 environment link").is_empty());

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
        .assert_redirect_to("/t3-hub");
    let page = settled(&app, &bob).await;
    assert_eq!(
        attempt_of(&page, "bob-kitchen-2"),
        json!({ "state": "done", "message": "Unlinked from bob-kitchen-1." })
    );
    let unlinks = commands(&processes, "t3 environment unlink");
    assert_eq!(unlinks.len(), 1);
    assert!(unlinks[0].command().contains("t3 environment unlink 'env-2'"));

    // A Box the hub does not link to is left alone.
    app.delete("/t3-hub/links/bob-kitchen-3")
        .with_cookies_from(&bob)
        .await
        .assert_redirect_to("/t3-hub");
    let page = settled(&app, &bob).await;
    assert_eq!(
        attempt_of(&page, "bob-kitchen-3"),
        json!({ "state": "done", "message": "bob-kitchen-3 was not linked into bob-kitchen-1." })
    );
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
        .assert_redirect_to("/t3-hub")
        .assert_session_missing("status");
    let page = settled(&app, &bob).await;
    let pairs = commands(&processes, "box.sh pair");
    assert_eq!(pairs.len(), 1);
    assert!(pairs[0].command().contains("/bob-kitchen-3 -- "));

    // Each row says how it went, and the line at the top counts them.
    assert_eq!(
        attempt_of(&page, "bob-kitchen-2"),
        json!({ "state": "done", "message": "Already linked into bob-kitchen-1." })
    );
    assert_eq!(
        attempt_of(&page, "bob-kitchen-3"),
        json!({ "state": "done", "message": "Linked into bob-kitchen-1." })
    );
    // A stopped Box is passed over with a line of its own, and is no failure of the hub.
    assert_eq!(
        attempt_of(&page, "bob-kitchen-4"),
        json!({ "state": "skipped", "message": "bob-kitchen-4 is stopped, so it was passed over." })
    );
    page.assert_inertia()
        .equals(
            "progress",
            json!({ "hub": "bob-kitchen-1", "total": 3, "pending": 0, "linked": 2, "skipped": 1, "failed": 0 }),
        )
        .etc();
    // The hub's linked environments are turned on once, before the Boxes, and each Box's own.
    let switches: Vec<String> = commands(&processes, "linkedEnvironmentsEnabled")
        .iter()
        .map(|switch| switch.command().split(" -- ").next().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        switches,
        [
            format!("sc connect -q {PROJECT}/bob-kitchen-1"),
            format!("sc connect -q {PROJECT}/bob-kitchen-1"),
            format!("sc connect -q {PROJECT}/bob-kitchen-3"),
        ]
    );

    Ok(())
}

/// The Machines `sc ls` lists, each running with its HTTPS hostname; a Launch's `sc create` adds one.
type Machines = Arc<Mutex<Vec<String>>>;

/// What a Box prints over the connection of a Launch that goes well.
fn box_output() -> String {
    "== 4. box\n-- repo: clone moyn-dev/kitchen\n   done 3s\nThread path: /threads/abc\n== 5. pairing\n\
     Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=ghu_LaunchPairing1234567890\n\
     App link: t3code://pair?token=ghu_LaunchPairing1234567890\n"
        .to_owned()
}

/// A Launch of `bob-kitchen-1` beside Bob's hub `bob-kitchen-2`; the hub answers a link with `link`.
fn launch_project(link: impl Into<process::FakeHandler>) -> ProcessFake {
    let machines: Machines = Arc::new(Mutex::new(vec!["bob-kitchen-2".to_owned()]));
    let listed = machines.clone();
    let created = machines.clone();
    process::fake()
        .with("sc ls --json *", move |_: &Invocation| {
            let names = listed.lock().unwrap().clone();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            process::result().output(listing(&names, &[]))
        })
        .with("sc create *", move |_: &Invocation| {
            created.lock().unwrap().push("bob-kitchen-1".to_owned());
            process::result().output("Machine created.\n")
        })
        .with(format!("sc connect -q {PROJECT}/bob-kitchen-1 -- true").as_str(), "")
        .with("sc connect -q * tar -x -C *", "")
        .with("sc connect -q *box.sh secrets*", box_output())
        .with("sc connect -q *linkedEnvironmentsEnabled*", "already\n")
        .with("sc connect -q *box.sh pair*", a_code())
        .with("sc connect -q *t3 environment link*", link)
        .with("sc connect -q *bash -s*", include_str!("fixtures/t3-unused.txt"))
        .prevent_stray_processes()
}

async fn launch_log() -> laravel::Result<String> {
    let lines = JobLine::query().order_by(JobLine::id.asc()).get().await?;
    Ok(lines.into_iter().map(|line| line.text + "\n").collect())
}

#[laravel::test(app = simulated_app)]
async fn a_launch_links_its_box_into_the_launchers_hub(app: Application) -> laravel::Result<()> {
    let processes =
        launch_project("Linked bob-kitchen-1.boxes.example.dev (env-1) with read-only access, until 2027-01-16.\n");
    let bob = sign_in(&app, "bob").await;
    bobs_hub(2, true).await?;

    app.post("/moyn-dev/kitchen/issues/1")
        .with_cookies_from(&bob)
        .await
        .assert_redirect();
    let job = Job::query().first().await?.expect("a job");
    assert_eq!(job.state, JobState::Done, "{}", launch_log().await?);

    let links = commands(&processes, "t3 environment link");
    assert_eq!(links.len(), 1);
    assert!(links[0].command().contains(&format!("{PROJECT}/bob-kitchen-2 -- ")));
    assert!(links[0].command().contains("'https://bob-kitchen-1.boxes.example.dev'"));
    assert_eq!(links[0].input(), Some(format!("{PAIRING_CODE}\n").as_bytes()));
    let log = launch_log().await?;
    assert!(log.contains("Linked into your T3 hub bob-kitchen-2.\n"), "{log}");
    assert!(!log.contains(PAIRING_CODE));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_link_that_fails_leaves_the_launch_done_with_a_line_in_its_log(app: Application) -> laravel::Result<()> {
    let processes = launch_project(process::result().exit_code(1).output(format!(
        "The peer refused the code {PAIRING_CODE}: Linked environments is off on that machine.\n"
    )));
    let bob = sign_in(&app, "bob").await;
    bobs_hub(2, true).await?;

    app.post("/moyn-dev/kitchen/issues/1")
        .with_cookies_from(&bob)
        .await
        .assert_redirect();
    let job = Job::query().first().await?.expect("a job");
    assert_eq!(job.state, JobState::Done);
    assert_eq!(commands(&processes, "t3 environment link").len(), 1);
    let log = launch_log().await?;
    assert!(
        log.contains(
            "!! not linked into your T3 hub bob-kitchen-2: T3 on the hub did not link: The peer refused the code [code]: \
             Linked environments is off on that machine.\n"
        ),
        "{log}"
    );
    assert!(!log.contains(PAIRING_CODE));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_launch_links_only_when_asked_or_when_the_hub_takes_new_boxes(app: Application) -> laravel::Result<()> {
    let linked = "Linked bob-kitchen-1.boxes.example.dev (env-1) with read-only access, until 2027-01-16.\n";
    let bob = sign_in(&app, "bob").await;
    let hub = bobs_hub(2, true).await?;

    // The launcher opts out for this Launch.
    let processes = launch_project(linked);
    app.post("/moyn-dev/kitchen/issues/1")
        .with_cookies_from(&bob)
        .form([("link_to_hub", "false")])
        .await
        .assert_redirect();
    assert_eq!(commands(&processes, "box.sh secrets").len(), 1, "the Launch ran");
    assert!(commands(&processes, "t3 environment link").is_empty());
    assert!(commands(&processes, "box.sh pair '2m'").is_empty());

    // A hub that does not take new Boxes links one when the Launch asks.
    let mut row = T3Hub::first_where(T3Hub::box_id.eq(hub.id)).await?.expect("a hub");
    update!(row { auto_link: false }).await?;
    let bob = sign_in(&app, "bob").await;
    let processes = launch_project(linked);
    app.post("/moyn-dev/kitchen/issues/1")
        .with_cookies_from(&bob)
        .await
        .assert_redirect();
    assert_eq!(commands(&processes, "box.sh secrets").len(), 1, "the Launch ran");
    assert!(commands(&processes, "t3 environment link").is_empty());
    let bob = sign_in(&app, "bob").await;
    let processes = launch_project(linked);
    app.post("/moyn-dev/kitchen/issues/1")
        .with_cookies_from(&bob)
        .form([("link_to_hub", "true")])
        .await
        .assert_redirect();
    assert_eq!(commands(&processes, "t3 environment link").len(), 1);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_hub_the_launch_cannot_read_leaves_the_launch_done_with_a_line_in_its_log(
    app: Application,
) -> laravel::Result<()> {
    let processes =
        launch_project("Linked bob-kitchen-1.boxes.example.dev (env-1) with read-only access, until 2027-01-16.\n");
    let bob = sign_in(&app, "bob").await;
    bobs_hub(2, true).await?;
    laravel::db::query!("DROP TABLE t3_hubs").statement().await?;

    app.post("/moyn-dev/kitchen/issues/1")
        .with_cookies_from(&bob)
        .await
        .assert_redirect();
    let job = Job::query().first().await?.expect("a job");
    let log = launch_log().await?;
    assert_eq!(job.state, JobState::Done, "{log}");
    assert!(log.contains("!! not linked into your T3 hub: "), "{log}");
    assert!(commands(&processes, "t3 environment link").is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_launch_page_offers_the_hub_unless_the_box_is_the_hub(app: Application) -> laravel::Result<()> {
    let _processes = boxes(&["bob-kitchen-2"], &[], &[]);
    let bob = sign_in(&app, "bob").await;

    app.get("/moyn-dev/kitchen/issues/1")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("hub", Value::Null)
        .etc();
    bobs_hub(2, false).await?;
    app.get("/moyn-dev/kitchen/issues/1")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("hub", json!({ "machine": "bob-kitchen-2", "auto_link": false }))
        .etc();
    app.get("/moyn-dev/kitchen/issues/2")
        .with_cookies_from(&bob)
        .await
        .assert_inertia()
        .equals("hub", Value::Null)
        .etc();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_deleted_box_is_unlinked_from_its_launchers_hub_alone(app: Application) -> laravel::Result<()> {
    let processes = boxes(
        &["bob-kitchen-1", "bob-kitchen-2", "carol-kitchen-3"],
        &[],
        &[("env-2", "bob-kitchen-2")],
    );
    sign_in(&app, "bob").await;
    sign_in(&app, "carol").await;
    bobs_hub(1, true).await?;
    let spoke = launched("bob", 2).await?;
    let carols = private_box("carol", 3).await?;
    create!(T3Hub {
        user_id: carols.user_id,
        box_id: carols.id,
    })
    .await?;

    assert_eq!(
        t3_hub::unlink_from_hub(&spoke).await?.as_deref(),
        Some("unlinked from the T3 hub bob-kitchen-1")
    );
    // Carol's hub runs, and is not asked: only Bob's own hub links Bob's Box.
    assert!(commands(&processes, "carol-kitchen-3").is_empty());
    let unlinks = commands(&processes, "t3 environment unlink");
    assert_eq!(unlinks.len(), 1);
    assert!(unlinks[0].command().contains("/bob-kitchen-1 -- "));

    Ok(())
}

/// Bob's hub `bob-kitchen-1` links to his running `bob-kitchen-2`, to his `bob-kitchen-5` and
/// `bob-kitchen-6` whose Machines are gone, to Carol's `carol-kitchen-3` whose Machine is gone,
/// to an address no Box has, and to one a person linked by hand. Unlinking `env-5` fails.
/// `bob-kitchen-2` lists `devices`.
async fn swept(app: &Application, devices: &str) -> laravel::Result<ProcessFake> {
    let list = json!([
        { "environmentId": "env-2", "urls": [origin("bob-kitchen-2")], "status": "reachable" },
        { "environmentId": "env-5", "urls": [origin("bob-kitchen-5")], "status": "unreachable" },
        { "environmentId": "env-6", "urls": [origin("bob-kitchen-6")], "status": "unreachable" },
        { "environmentId": "env-3", "urls": [origin("carol-kitchen-3")], "status": "unreachable" },
        { "environmentId": "env-x", "urls": ["https://gone-kitchen-9.boxes.example.dev"], "status": "unreachable" },
        { "environmentId": "env-h", "urls": ["https://laptop.tail0000.ts.net:3773"], "status": "reachable" },
    ])
    .to_string();
    sign_in(app, "bob").await;
    sign_in(app, "carol").await;
    bobs_hub(1, true).await?;
    for number in [2, 5, 6] {
        launched("bob", number).await?;
    }
    launched("carol", 3).await?;

    Ok(process::fake()
        .with("sc ls --json *", listing(&["bob-kitchen-1", "bob-kitchen-2"], &[]))
        .with("sc connect -q *t3 environment list --json*", list)
        .with(
            "sc connect -q *t3 environment unlink 'env-5'*",
            process::result().exit_code(1).output("T3 is busy\n"),
        )
        .with(
            "sc connect -q *t3 environment unlink*",
            "Forgot it and ended its session there\n",
        )
        .with("sc connect -q *t3 auth session revoke*", "")
        .with(
            "sc connect -q *bash -s*",
            format!("Pairings: []\nDevices: {devices}\nThreads: {{\"threads\":[]}}\n"),
        )
        .prevent_stray_processes())
}

fn unlinked(processes: &ProcessFake) -> Vec<String> {
    commands(processes, "t3 environment unlink")
        .iter()
        .filter_map(|process| {
            let command = process.command();
            let start = command.find("unlink '")? + "unlink '".len();
            Some(command[start..].split('\'').next()?.to_owned())
        })
        .collect()
}

#[laravel::test(app = simulated_app)]
async fn the_sweep_unlinks_only_the_owners_boxes_that_are_gone_and_leaves_every_other_link(
    app: Application,
) -> laravel::Result<()> {
    let processes = swept(&app, "[]").await?;

    t3_hub::sweep().await?;
    // `env-5` failed and `env-6` was still unlinked. Carol's Box, an address no Box has and the
    // link made by hand are not the Kitchen's.
    assert_eq!(unlinked(&processes), ["env-5", "env-6"]);
    assert!(commands(&processes, "session revoke").is_empty());

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_sweep_revokes_and_unlinks_a_box_its_owner_no_longer_reaches(app: Application) -> laravel::Result<()> {
    let devices = json!([
        { "sessionId": "hub-session-1", "issuedAt": "then", "connected": true, "lastConnectedAt": null,
          "client": { "label": "T3 Code · bob-kitchen-1.boxes.moyn", "deviceType": "bot" } },
        { "sessionId": "phone-1", "issuedAt": "then", "connected": true, "lastConnectedAt": null,
          "client": { "label": "Phone", "deviceType": "mobile" } },
    ])
    .to_string();
    let processes = swept(&app, &devices).await?;
    // Bob left the organization, and the Kitchen's last yes is older than its bound.
    app.post("/auth/simulate")
        .form([("token", SIMULATE_TOKEN), ("login", "bob"), ("member", "false")])
        .await;
    let mut bob = User::first_where(User::login.eq("bob")).await?.expect("bob");
    update!(bob {
        membership_confirmed_at: None::<laravel::time::Timestamp>,
        membership_asked_at: None::<laravel::time::Timestamp>,
    })
    .await?;

    t3_hub::sweep().await?;
    let revokes = commands(&processes, "session revoke");
    assert_eq!(revokes.len(), 1);
    assert!(revokes[0].command().contains("/bob-kitchen-2 -- "));
    assert!(revokes[0].command().contains("hub-session-1"));
    assert_eq!(unlinked(&processes), ["env-2", "env-5", "env-6"]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_sweep_leaves_a_hub_that_is_not_running_alone(app: Application) -> laravel::Result<()> {
    let processes = boxes(&["bob-kitchen-1"], &["bob-kitchen-1"], &[]);
    sign_in(&app, "bob").await;
    bobs_hub(1, true).await?;

    t3_hub::sweep().await?;
    assert_eq!(processes.ran().len(), 1, "only sc ls");

    Ok(())
}
