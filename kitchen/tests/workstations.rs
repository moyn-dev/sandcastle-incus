//! Workstations (ADR-0009, #612): the sign-up, the key's guard and the Workstation API.

mod support;

use app::actions::workstations::{Access, LinkChoice};
use app::models::{BoxRecord, Workstation, WorkstationLink, WorkstationSignUp};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::json;
use support::cli::*;
use support::workstations::*;

fn bob() -> Person {
    Person::new("bob")
}

#[laravel::test(app = simulated_app)]
async fn a_sign_up_is_approved_by_typing_its_code_and_collected_once(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let started = start_sign_up(&app).await;
    let code = started["user_code"].as_str().unwrap().to_owned();
    let secret = started["secret"].as_str().unwrap().to_owned();
    assert_eq!(started["url"], format!("{KITCHEN}/settings/workstations/approve"));
    assert!(started.get("url_complete").is_none(), "no link carries the code");
    assert!(!started.to_string().contains(&format!("code={code}")));
    assert_eq!(started["expires_in"], 600);

    // A link that names the code fills in nothing.
    app.get(format!("/settings/workstations/approve?code={code}"))
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Workstations/Approve")
        .equals("state", "enter_code")
        .equals("sign_up", json!(null));
    poll(&app, &secret)
        .await
        .assert_ok()
        .assert_json(json!({ "state": "pending" }));

    app.post("/settings/workstations/approve")
        .with_cookies_from(&browser)
        .form([("code", code.to_lowercase().replace('-', "").as_str())])
        .await
        .assert_ok()
        .assert_inertia()
        .component("Workstations/Approve")
        .equals("state", "confirm")
        .equals("sign_up.hostname", HOSTNAME)
        .equals("sign_up.source_ip", "127.0.0.1")
        .has("sign_up.started_at");
    approve(&app, &browser, &code, "read-only")
        .await
        .assert_ok()
        .assert_inertia()
        .equals("state", "approved")
        .equals("workstation.name", HOSTNAME)
        .equals("workstation.access", "read-only");

    let answer = poll(&app, &secret).await.assert_ok().json();
    assert_eq!(answer["state"], "approved");
    assert_eq!(answer["login"], "bob");
    assert!(answer["key"].as_str().unwrap().starts_with("scws_"));
    assert_eq!(answer["key"].as_str().unwrap().len(), 5 + 48);
    let workstation = Workstation::first_where(Workstation::user_id.eq(user("bob").await?.id))
        .await?
        .expect("one Workstation");
    assert_eq!(
        answer["workstation"],
        json!({ "id": format!("W-{}", workstation.id), "name": HOSTNAME })
    );
    assert_eq!(workstation.access, Access::ReadOnly);

    poll(&app, &secret).await.assert_status(410);
    assert_eq!(Workstation::query().count().await?, 1, "the key came once");
    poll(&app, "no-such-secret").await.assert_not_found();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_sign_up_expires_unapproved_and_uncollected(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let late = start_sign_up(&app).await;
    app.travel(11.minutes());
    app.post("/settings/workstations/approve")
        .with_cookies_from(&browser)
        .form([("code", late["user_code"].as_str().unwrap())])
        .await
        .assert_not_found();
    poll(&app, late["secret"].as_str().unwrap()).await.assert_status(410);

    let uncollected = start_sign_up(&app).await;
    let browser = sign_in(&app, &bob()).await;
    approve(&app, &browser, uncollected["user_code"].as_str().unwrap(), "auto")
        .await
        .assert_ok();
    app.travel(3.minutes());
    poll(&app, uncollected["secret"].as_str().unwrap())
        .await
        .assert_status(410);
    assert_eq!(Workstation::query().count().await?, 0);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_person_has_at_most_ten_workstations(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let bob = user("bob").await?;
    for n in 0..10 {
        create!(Workstation {
            user_id: bob.id,
            name: format!("machine {n}"),
            key_hash: app::models::SecretHash(format!("{n:064}")),
            access: Access::Auto,
            hostname: "h",
            t3_version: "v",
            source_ip: "127.0.0.1",
            created_at: laravel::now(),
        })
        .await?;
    }
    let started = start_sign_up(&app).await;

    approve(&app, &browser, started["user_code"].as_str().unwrap(), "auto")
        .await
        .assert_status(409)
        .assert_inertia()
        .equals("state", "confirm")
        .equals(
            "error",
            "You have 10 Workstations. Remove one in Settings before you add another.",
        );
    poll(&app, started["secret"].as_str().unwrap())
        .await
        .assert_ok()
        .assert_json(json!({ "state": "pending" }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn typing_codes_is_limited_per_browser_session(app: Application) {
    let browser = sign_in(&app, &bob()).await;
    for _ in 0..10 {
        app.post("/settings/workstations/approve")
            .with_cookies_from(&browser)
            .form([("code", "BCDF-GHJK")])
            .await
            .assert_not_found();
    }
    app.post("/settings/workstations/approve")
        .with_cookies_from(&browser)
        .form([("code", "BCDF-GHJK")])
        .await
        .assert_status(429);
}

/// The routes of `src/routes/*.rs`, read from the source, as `(method, path)`. `/api` routes are
/// under the group's prefix, the MCP and probe routes are not.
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

/// Routes anyone may call without a credential: a key changes nothing there.
const NO_CREDENTIAL: &[&str] = &[
    "GET /",
    "GET /auth/github/redirect",
    "GET /auth/github/callback",
    "POST /sign-out",
    "GET /healthz",
    "POST /api/github-token",
    "POST /api/github-token/grants",
    "POST /api/cli/sign-ins",
    "POST /api/cli/sign-ins/poll",
    "DELETE /api/cli/token",
    "POST /api/github/webhook",
    "GET /setup/github-app/callback",
    "POST /api/workstation/sign-ups",
    "POST /api/workstation/sign-ups/poll",
];

#[laravel::test(app = simulated_app)]
async fn a_workstation_key_opens_nothing_but_the_workstation_api(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, _) = workstation_of(&app, &browser, "auto").await;

    let routes = every_route();
    assert!(routes.len() > 80, "the routes were read: {}", routes.len());
    let mut asked = 0;
    for (method, path) in routes {
        let endpoint = format!("{method} {path}");
        if path.starts_with("/api/workstation/") || NO_CREDENTIAL.contains(&endpoint.as_str()) {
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
        let with_key = request()
            .token(&key)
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
            with_key, as_guest,
            "{endpoint} answered a Workstation key unlike a guest"
        );
        asked += 1;
    }
    assert!(asked > 60);

    ws_get(&app, &key, "/api/workstation/boxes").await.assert_ok();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_off_the_list_is_one_answer_whoever_it_is(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let alice_browser = sign_in(&app, &Person::new("alice")).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;
    let (_, other) = workstation_of(&app, &browser, "auto").await;
    let (_, alices) = workstation_of(&app, &alice_browser, "auto").await;
    let (mine, _) = launched_box("bob", "kitchen", 7).await?;
    let (elsewhere, _) = launched_box("bob", "kitchen", 8).await?;
    let (theirs, _) = launched_box("alice", "kitchen", 9).await?;
    choose(&mine, &workstation).await;
    choose(&elsewhere, &other).await;
    choose(&theirs, &alices).await;
    for machine in ["bob-kitchen-7", "bob-kitchen-8", "alice-kitchen-9"] {
        project.run(machine);
    }

    let list = ws_get(&app, &key, "/api/workstation/boxes").await.assert_ok().json();
    assert_eq!(list["boxes"].as_array().unwrap().len(), 1);
    assert_eq!(list["boxes"][0]["box"], format!("B-{}", mine.id));
    assert_eq!(list["access"], "auto");

    let answer = |id: String| {
        let app = &app;
        let key = &key;
        async move {
            ws_post(
                app,
                key,
                &format!("/api/workstation/boxes/{id}/pairing"),
                json!({ "renew": false }),
            )
            .await
            .assert_not_found()
            .json()
        }
    };
    let off = answer(format!("B-{}", elsewhere.id)).await;
    let other_persons = answer(format!("B-{}", theirs.id)).await;
    let unknown = answer("B-99999".to_owned()).await;
    let shape = |value: &serde_json::Value, id: &str| value["error"].as_str().unwrap().replace(id, "B-x");
    assert_eq!(shape(&off, &format!("B-{}", elsewhere.id)), shape(&unknown, "B-99999"));
    assert_eq!(
        shape(&other_persons, &format!("B-{}", theirs.id)),
        shape(&unknown, "B-99999")
    );
    for machine in ["bob-kitchen-8", "alice-kitchen-9"] {
        assert_eq!(project.t3(machine).connects, 0, "nothing reached {machine}");
    }

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_pairing_code_is_scoped_recorded_and_answered_once(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "read-only").await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    choose(&record, &workstation).await;

    pairing(&app, &key, &record, false)
        .await
        .assert_status(409)
        .assert_json(json!({ "error": "not_running" }));
    project.run("bob-kitchen-7");
    let answer = pairing(&app, &key, &record, false).await;
    let answer = answer.assert_ok();
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    let answer = answer.json();
    assert_eq!(answer["code"], CODE);
    assert_eq!(answer["url"], "https://bob-kitchen-7.boxes.example.dev");
    let inputs: Vec<String> = processes
        .ran()
        .iter()
        .filter(|run| run.command().contains("workstation-pairing"))
        .map(|run| String::from_utf8_lossy(run.input().unwrap_or_default()).into_owned())
        .collect();
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0].contains("label='Workstation W-"));
    assert!(inputs[0].contains("scopes=(--scope orchestration:read)\n"));

    let link = WorkstationLink::first_where(WorkstationLink::box_id.eq(record.id))
        .await?
        .expect("a row per code");
    assert_eq!(link.scopes, "orchestration:read");
    assert_eq!(link.workstation_id, Some(workstation.id));

    let open = pairing(&app, &key, &record, false).await.assert_status(409).json();
    assert_eq!(open["error"], "window_open");
    let retry_after = open["retry_after"].as_i64().expect("retry_after");
    assert!((148..=150).contains(&retry_after), "retry_after {retry_after}");

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_box_that_makes_a_wider_code_is_refused_and_the_code_revoked(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    choose(&record, &workstation).await;
    project.run("bob-kitchen-7");
    project.with_t3("bob-kitchen-7", |t3| t3.wider = true);

    let answer = pairing(&app, &key, &record, false).await;
    let answer = answer.assert_status(409);
    answer.assert_json(json!({ "error": "relaunch_needed" }));
    assert!(!answer.text().contains(CODE));
    let t3 = project.t3("bob-kitchen-7");
    assert!(t3.pairings.is_empty(), "the wider code was revoked");
    assert_eq!(t3.revoked_pairings.len(), 1);
    assert_eq!(WorkstationLink::query().count().await?, 0);

    project.with_t3("bob-kitchen-7", |t3| t3.links_off = true);
    project.with_t3("bob-kitchen-7", |t3| t3.wider = false);
    pairing(&app, &key, &record, false)
        .await
        .assert_status(409)
        .assert_json(json!({ "error": "links_off" }));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_renewal_waits_while_a_thread_runs_unless_it_lowers_the_access(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    choose(&record, &workstation).await;
    project.run("bob-kitchen-7");

    pairing(&app, &key, &record, false).await.assert_ok();
    project.redeem("bob-kitchen-7", "link-session");
    app.travel(3.minutes());
    project.advance(180);
    project.with_t3("bob-kitchen-7", |t3| t3.working = true);

    pairing(&app, &key, &record, true)
        .await
        .assert_status(409)
        .assert_json(json!({ "error": "busy", "retry_after": 300 }));
    pairing(&app, &key, &record, false).await.assert_ok();

    // A lower access never waits for a thread.
    app.travel(3.minutes());
    project.advance(180);
    let mut lowered = Workstation::find(workstation.id).await?.unwrap();
    update!(lowered {
        access: Access::ReadOnly
    })
    .await?;
    pairing(&app, &key, &record, true).await.assert_ok();

    // In the link's last 24 hours it renews anyway, and says so.
    app.travel(3.minutes());
    project.advance(180);
    let mut newest = WorkstationLink::query()
        .filter(WorkstationLink::box_id.eq(record.id))
        .order_by(WorkstationLink::id.desc())
        .first()
        .await?
        .unwrap();
    update!(newest {
        link_until: laravel::time::Timestamp::from(laravel::now()) + 2.hours(),
    })
    .await?;
    pairing(&app, &key, &record, true).await.assert_ok();
    let renewed = WorkstationLink::query()
        .filter(WorkstationLink::box_id.eq(record.id))
        .order_by(WorkstationLink::id.desc())
        .first()
        .await?
        .unwrap();
    assert!(renewed.last_message.unwrap().contains("24 hours"));

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_report_is_kept_for_a_box_on_the_list_only(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let (other, _) = launched_box("bob", "kitchen", 8).await?;
    choose(&record, &workstation).await;
    project.run("bob-kitchen-7");
    pairing(&app, &key, &record, false).await.assert_ok();

    let report = |link_until: String| {
        let (app, key) = (&app, &key);
        let body = json!({ "box": format!("B-{}", record.id), "result": "linked", "link_until": link_until, "message": "x".repeat(400) });
        async move { ws_post(app, key, "/api/workstation/reports", body).await }
    };
    let row = || async {
        WorkstationLink::first_where(WorkstationLink::box_id.eq(record.id))
            .await
            .unwrap()
            .unwrap()
    };
    let window_start = row().await.window_start;
    let in_twenty_days = window_start + (20 * 24).hours();
    report(in_twenty_days.to_string()).await.assert_no_content();
    let link = row().await;
    assert_eq!(link.last_result.as_deref(), Some("linked"));
    assert_eq!(link.last_message.unwrap().chars().count(), 300);
    assert_eq!(link.link_until, Some(in_twenty_days));

    let list = ws_get(&app, &key, "/api/workstation/boxes").await.assert_ok().json();
    let listed: Timestamp = list["boxes"][0]["link_until"].as_str().unwrap().parse().unwrap();
    assert_eq!(listed, in_twenty_days);

    // A reported end is kept within T3's 30 days from the window, and never before now.
    report("2099-01-01T00:00:00Z".to_owned()).await.assert_no_content();
    assert_eq!(row().await.link_until, Some(window_start + (30 * 24).hours()));
    let before = Timestamp::from(laravel::now());
    report("2000-01-01T00:00:00Z".to_owned()).await.assert_no_content();
    assert!(row().await.link_until.unwrap() >= before);

    ws_post(
        &app,
        &key,
        "/api/workstation/reports",
        json!({ "box": format!("B-{}", other.id), "result": "linked" }),
    )
    .await
    .assert_not_found();
    ws_post(
        &app,
        &key,
        "/api/workstation/reports",
        json!({ "box": format!("B-{}", record.id), "result": "pwned" }),
    )
    .await
    .assert_status(422);

    Ok(())
}

/// Decision 11: the service unlinks a Box once it left the list, and reports that. The report is
/// stored on the Box's row of this Workstation; nothing else is taken for a Box off the list.
#[laravel::test(app = simulated_app)]
async fn an_unlinked_report_is_kept_for_a_box_that_left_the_list(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;
    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let (never, _) = launched_box("bob", "kitchen", 8).await?;
    choose(&record, &workstation).await;
    project.run("bob-kitchen-7");
    pairing(&app, &key, &record, false).await.assert_ok();
    let mut left = BoxRecord::find(record.id).await?.unwrap();
    let (stored, id) = LinkChoice::DontLink.columns();
    update!(left {
        link_choice: stored,
        link_workstation_id: id,
    })
    .await?;
    let report = |id: u64, result: &'static str| {
        let (app, key) = (&app, &key);
        async move {
            ws_post(
                app,
                key,
                "/api/workstation/reports",
                json!({ "box": format!("B-{id}"), "result": result }),
            )
            .await
        }
    };

    report(record.id, "linked").await.assert_not_found();
    report(record.id, "unlinked").await.assert_no_content();
    let link = WorkstationLink::first_where(WorkstationLink::box_id.eq(record.id))
        .await?
        .unwrap();
    assert_eq!(link.last_result.as_deref(), Some("unlinked"));
    report(never.id, "unlinked").await.assert_not_found();

    Ok(())
}

/// Reports are limited per Workstation: one that sends too many does not hold up another
/// Workstation of the same person.
#[laravel::test(app = simulated_app)]
async fn reports_are_limited_per_workstation(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let (busy, _) = workstation_of(&app, &browser, "auto").await;
    let (quiet, _) = workstation_of(&app, &browser, "auto").await;
    let body = json!({ "box": "B-999999", "result": "linked" });
    let path = "/api/workstation/reports";

    for _ in 0..60 {
        ws_post(&app, &busy, path, body.clone()).await.assert_not_found();
    }
    ws_post(&app, &busy, path, body.clone()).await.assert_status(429);
    ws_post(&app, &quiet, path, body).await.assert_not_found();

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn the_list_answers_at_once_when_it_differs_and_holds_when_it_does_not(app: Application) -> laravel::Result<()> {
    let project = Project::new();
    let _processes = project.fake().prevent_stray_processes();
    let browser = sign_in(&app, &bob()).await;
    let (key, workstation) = workstation_of(&app, &browser, "auto").await;
    let first = ws_get(&app, &key, "/api/workstation/boxes?after=").await;
    let first = first.assert_ok().json();
    assert_eq!(first["boxes"], json!([]));
    let version = first["version"].as_str().unwrap().to_owned();

    let (record, _) = launched_box("bob", "kitchen", 7).await?;
    let after = format!("/api/workstation/boxes?after={version}");
    let (changed, _) = tokio::join!(ws_get(&app, &key, &after), async {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        choose(&record, &workstation).await
    });
    let changed = changed.assert_ok().json();
    assert_ne!(changed["version"], version);
    assert_eq!(changed["boxes"][0]["box"], format!("B-{}", record.id));
    assert_eq!(changed["boxes"][0]["running"], false);

    Ok(())
}

#[laravel::test(app = simulated_app)]
async fn a_key_unused_for_ninety_days_stops_and_the_workstation_stays(app: Application) -> laravel::Result<()> {
    let browser = sign_in(&app, &bob()).await;
    let (key, _) = workstation_of(&app, &browser, "auto").await;
    ws_get(&app, &key, "/api/workstation/boxes").await.assert_ok();

    app.travel(91.days());
    let _browser = sign_in(&app, &bob()).await;
    ws_get(&app, &key, "/api/workstation/boxes").await.assert_unauthorized();
    assert_eq!(Workstation::query().count().await?, 1);
    assert_eq!(WorkstationSignUp::query().count().await?, 0);

    Ok(())
}
