//! Workstations and rules in Settings, and a Box's Link to on its card (ADR-0009, #612).

mod support;

use app::actions::workstations::{Access, LinkChoice, RuleScope};
use app::models::{BoxRecord, SecretHash, User, Workstation, WorkstationLink, WorkstationRule};
use laravel::model::{create, update};
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use support::cli::*;
use support::workstations::*;

const MACHINE: &str = "bob-kitchen-7";
const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn bob() -> Person {
    Person::new("bob").writes("moyn-dev/kitchen")
}

async fn workstation(user: &User, name: &str, access: Access) -> laravel::Result<Workstation> {
    create!(Workstation {
        user_id: user.id,
        name: name,
        key_hash: SecretHash(format!("{HASH}{name}")),
        access: access,
        hostname: name,
        t3_version: "0.1.17",
        source_ip: "100.64.0.9",
        created_at: laravel::now(),
    })
    .await
}

fn status(response: &TestResponse) -> String {
    response
        .session("status")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

async fn settings(app: &Application, browser: &TestResponse) -> TestResponse {
    app.get("/settings").with_cookies_from(browser).await
}

#[laravel::test(app = simulated_app)]
async fn settings_lists_the_persons_workstations_and_never_a_key_or_hash(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    sign_in(&app, &Person::new("ada")).await;
    let bob = user("bob").await?;
    let laptop = workstation(&bob, "laptop", Access::Auto).await?;
    let mut old = workstation(&bob, "old-desk", Access::ReadOnly).await?;
    update!(old {
        last_used_at: laravel::now() - (91 * 24).hours(),
    })
    .await?;
    workstation(&user("ada").await?, "adas-machine", Access::Auto).await?;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    create!(WorkstationLink {
        workstation_id: laptop.id,
        was_workstation: laptop.id,
        user_id: bob.id,
        box_id: record.id,
        pairing_id: "pair-1",
        scopes: "orchestration:read",
        window_start: laravel::now(),
        window_end: laravel::now(),
        last_result: "linked",
        last_message: "linked at auto",
        reported_at: laravel::now(),
        created_at: laravel::now(),
    })
    .await?;

    let page = settings(&app, &browser).await;
    page.assert_ok();
    page.assert_inertia()
        .component("Settings/Show")
        .has_count("workstations.list", 2)
        .equals("workstations.list.0.id", format!("W-{}", laptop.id))
        .equals("workstations.list.0.name", "laptop")
        .equals("workstations.list.0.access", "auto")
        .equals("workstations.list.0.source_ip", "100.64.0.9")
        .equals("workstations.list.0.key_expired", false)
        .has("workstations.list.0.created_at")
        .equals("workstations.list.0.links.0.box", format!("B-{}", record.id))
        .equals("workstations.list.0.links.0.result", "linked")
        .equals("workstations.list.1.key_expired", true)
        .equals("sign_up_command", format!("sc workstation sign-up --kitchen {KITCHEN}"))
        .contains("access_levels", "approval-required");
    let body = page.text();
    for secret in [HASH, "key_hash", "secret_hash", "adas-machine"] {
        assert!(!body.contains(secret), "Settings holds {secret}");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn lowering_the_access_ends_the_wider_link_and_says_what_stays(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, laptop) = workstation_of(&app, &browser, "auto").await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let record = choose(&record, &laptop).await;
    project.run(MACHINE);
    pairing(&app, &key, &record, false).await.assert_ok();
    project.redeem(MACHINE, "link-session");
    app.travel(3.minutes());
    project.advance(180);

    let changed = app
        .put(format!("/settings/workstations/W-{}", laptop.id))
        .with_cookies_from(&browser)
        .json(json!({ "access": "read-only" }))
        .await;
    changed.assert_redirect_to("/settings");
    let said = status(&changed);
    assert!(said.contains("Only relaunching or deleting a Box clears"), "{said}");
    assert!(said.contains(MACHINE), "it names the Box it operated on: {said}");
    assert_eq!(Workstation::find(laptop.id).await?.unwrap().access, Access::ReadOnly);
    assert_eq!(project.t3(MACHINE).revoked_sessions, ["link-session"]);

    app.put(format!("/settings/workstations/W-{}", laptop.id))
        .with_cookies_from(&browser)
        .json(json!({ "access": "everything" }))
        .await
        .assert_invalid(&["access"]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn removing_a_workstation_stops_its_key_and_another_persons_is_not_found(
    app: Application,
) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, laptop) = workstation_of(&app, &browser, "auto").await;
    let ada = sign_in(&app, &Person::new("ada")).await;

    app.delete(format!("/settings/workstations/W-{}", laptop.id))
        .with_cookies_from(&ada)
        .await
        .assert_not_found();
    app.put(format!("/settings/workstations/W-{}", laptop.id))
        .with_cookies_from(&ada)
        .json(json!({ "access": "read-only" }))
        .await
        .assert_not_found();
    assert_eq!(Workstation::find(laptop.id).await?.unwrap().access, Access::Auto);

    let removed = app
        .delete(format!("/settings/workstations/W-{}", laptop.id))
        .with_cookies_from(&browser)
        .await;
    removed.assert_redirect_to("/settings");
    assert!(
        status(&removed).contains("Only relaunching or deleting"),
        "{}",
        status(&removed)
    );
    assert!(Workstation::find(laptop.id).await?.is_none());
    ws_get(&app, &key, "/api/workstation/boxes").await.assert_unauthorized();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn rules_are_added_changed_and_deleted_and_name_only_the_persons_own_workstations(
    app: Application,
) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    sign_in(&app, &Person::new("ada")).await;
    let bob = user("bob").await?;
    let laptop = workstation(&bob, "laptop", Access::Auto).await?;
    let home = workstation(&bob, "home", Access::Auto).await?;
    let adas = workstation(&user("ada").await?, "adas", Access::Auto).await?;
    let post = |body: Value| {
        app.post("/settings/workstation-rules")
            .with_cookies_from(&browser)
            .json(body)
    };

    post(json!({ "scope": "repository", "subject": "moyn-dev/kitchen", "workstation_id": laptop.id }))
        .await
        .assert_redirect_to("/settings");
    post(json!({ "scope": "owner", "subject": "Moyn-Dev", "workstation_id": home.id }))
        .await
        .assert_redirect_to("/settings");
    post(json!({ "scope": "everything_else", "workstation_id": null }))
        .await
        .assert_redirect_to("/settings");
    let rules = WorkstationRule::query()
        .filter(WorkstationRule::user_id.eq(bob.id))
        .order_by(WorkstationRule::id.asc())
        .get()
        .await?;
    let saved: Vec<_> = rules
        .iter()
        .map(|rule| (rule.scope, rule.subject.as_str(), rule.workstation_id))
        .collect();
    assert_eq!(
        saved,
        [
            (RuleScope::Repository, "moyn-dev/kitchen", Some(laptop.id)),
            (RuleScope::Owner, "moyn-dev", Some(home.id)),
            (RuleScope::EverythingElse, "", None),
        ],
        "subjects are lower case"
    );
    assert!(rules[0].repository_id.is_some(), "a repository rule keeps GitHub's id");

    // Another person's Workstation, or none, is refused, and nothing is saved.
    post(json!({ "scope": "owner", "subject": "thieso2", "workstation_id": adas.id }))
        .await
        .assert_invalid(&["workstation_id"]);
    post(json!({ "scope": "owner", "subject": "thieso2", "workstation_id": 9999 }))
        .await
        .assert_invalid(&["workstation_id"]);
    post(json!({ "scope": "repository", "subject": "not a repo", "workstation_id": laptop.id }))
        .await
        .assert_invalid(&["subject"]);
    post(json!({ "scope": "repository", "subject": "moyn-dev/hidden", "workstation_id": laptop.id }))
        .await
        .assert_invalid(&["subject"]);
    assert_eq!(WorkstationRule::query().count().await?, 3);

    // Saving a subject again changes its rule.
    post(json!({ "scope": "owner", "subject": "moyn-dev", "workstation_id": laptop.id }))
        .await
        .assert_redirect_to("/settings");
    assert_eq!(WorkstationRule::query().count().await?, 3);

    let path = format!("/settings/workstation-rules/{}", rules[1].id);
    app.put(&path)
        .with_cookies_from(&browser)
        .json(json!({ "workstation_id": adas.id }))
        .await
        .assert_invalid(&["workstation_id"]);
    app.put(&path)
        .with_cookies_from(&browser)
        .json(json!({ "workstation_id": null }))
        .await
        .assert_redirect_to("/settings");
    assert_eq!(WorkstationRule::find(rules[1].id).await?.unwrap().workstation_id, None);

    let ada = sign_in(&app, &Person::new("ada")).await;
    app.delete(&path).with_cookies_from(&ada).await.assert_not_found();
    app.put(&path)
        .with_cookies_from(&ada)
        .json(json!({ "workstation_id": null }))
        .await
        .assert_not_found();
    app.delete(&path)
        .with_cookies_from(&browser)
        .await
        .assert_redirect_to("/settings");
    assert!(WorkstationRule::find(rules[1].id).await?.is_none());

    settings(&app, &browser)
        .await
        .assert_inertia()
        .has_count("workstations.rules", 2)
        .equals("workstations.rules.0.subject", "moyn-dev/kitchen")
        .equals("workstations.rules.0.scope", "repository");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_changed_rule_ends_the_old_workstations_link(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, laptop) = workstation_of(&app, &browser, "auto").await;
    app.post("/settings/workstation-rules")
        .with_cookies_from(&browser)
        .json(json!({ "scope": "everything_else", "workstation_id": laptop.id }))
        .await
        .assert_redirect_to("/settings");
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    project.run(MACHINE);
    pairing(&app, &key, &record, false).await.assert_ok();
    project.redeem(MACHINE, "link-session");
    app.travel(3.minutes());
    project.advance(180);

    let rule = WorkstationRule::first_where(WorkstationRule::user_id.eq(laptop.user_id))
        .await?
        .unwrap();
    app.put(format!("/settings/workstation-rules/{}", rule.id))
        .with_cookies_from(&browser)
        .json(json!({ "workstation_id": null }))
        .await
        .assert_redirect_to("/settings");

    assert_eq!(project.t3(MACHINE).revoked_sessions, ["link-session"]);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_launcher_changes_a_boxs_link_to_on_its_card_and_nobody_else_can(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let bob = user("bob").await?;
    let laptop = workstation(&bob, "laptop", Access::Auto).await?;
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/kitchen")).await;
    let adas = workstation(&user("ada").await?, "adas", Access::Auto).await?;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let put = |browser: &TestResponse, link_to: &str| {
        app.put(format!("/boxes/{MACHINE}/link"))
            .with_cookies_from(browser)
            .json(json!({ "link_to": link_to, "return": "/?view=mine" }))
    };

    put(&browser, "laptop").await.assert_redirect_to("/?view=mine");
    assert_eq!(
        BoxRecord::find(record.id).await?.unwrap().link_to(),
        LinkChoice::Workstation(laptop.workstation_id())
    );
    put(&browser, "none").await.assert_redirect_to("/?view=mine");
    assert_eq!(
        BoxRecord::find(record.id).await?.unwrap().link_to(),
        LinkChoice::DontLink
    );
    put(&browser, &format!("W-{}", laptop.id)).await.assert_redirect();
    put(&browser, "adas").await.assert_invalid(&["link_to"]);
    put(&browser, &format!("W-{}", adas.id))
        .await
        .assert_invalid(&["link_to"]);

    // The card shows the choice and who links the Box now, to its launcher alone.
    let row = |page: &TestResponse| -> Value {
        page.assert_inertia()
            .prop("boxes")
            .and_then(|boxes| boxes.as_array()?.iter().find(|row| row["machine"] == MACHINE).cloned())
            .expect("the Box's card")
    };
    let mine = app.get("/?view=mine").with_cookies_from(&browser).await;
    assert_eq!(
        row(&mine)["link_to"],
        json!({ "choice": format!("W-{}", laptop.id), "workstation": "laptop" })
    );
    assert!(!mine.text().contains(HASH), "no key hash in the Dashboard");
    let theirs = app.get("/?view=others").with_cookies_from(&ada).await;
    assert_eq!(
        row(&theirs)["link_to"],
        json!(null),
        "another person's Workstations are theirs"
    );

    // Ada may write to the repository, and still may not choose for bob's Box.
    put(&ada, "adas").await.assert_not_found();
    put(&ada, "auto").await.assert_not_found();
    assert_eq!(
        BoxRecord::find(record.id).await?.unwrap().link_to(),
        LinkChoice::Workstation(laptop.workstation_id())
    );

    Ok(())
}
