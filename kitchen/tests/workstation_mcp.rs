//! A Workstation's own MCP access (ADR-0009, decisions 2, 18 and 19, #612): its token, made in
//! Settings and shown once, and what the Workstation's agents may do with it.

mod support;

use app::actions::membership;
use app::models::Workstation;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;
use support::cli::*;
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
