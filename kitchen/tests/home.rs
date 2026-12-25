use laravel::testing::prelude::*;

#[laravel::test]
async fn the_home_page_renders(app: Application) {
    app.get("/")
        .await
        .assert_ok()
        .assert_inertia()
        .component("Home")
        .has("version");
}

#[laravel::test]
async fn an_unknown_page_is_not_found(app: Application) {
    app.get("/no-such-page").await.assert_not_found();
}

mod support;

use serde_json::json;
use support::cli::{Person, simulated_app};

/// Settings (#428) links to every page the header linked to before: Boxes is the Dashboard and
/// Jobs is still in the header; Stats, Jot, Cleanup and Sign out moved here, beside the pages
/// reached from elsewhere.
#[laravel::test(app = simulated_app)]
async fn settings_links_to_the_pages_the_header_used_to(app: Application) -> laravel::Result<()> {
    let browser = support::cli::sign_in(&app, &Person::new("lena").writes("moyn-dev/kitchen")).await;

    app.get("/settings")
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Settings/Show")
        .equals("links.jot", "/jot")
        .equals("links.cleanup", "/cleanup")
        .equals("links.statistics", "/stats")
        .equals("links.link_previews", "/links")
        .equals("links.sign_out", "/sign-out")
        .equals("links.github_app", json!(null))
        .equals("github_signed_in", true)
        .equals("mcp_url", "https://kitchen.example.dev/mcp")
        .equals("cleanup.mode", "off")
        .etc();
    for page in ["/jot", "/cleanup", "/stats", "/links", "/jobs", "/"] {
        app.get(page).with_cookies_from(&browser).await.assert_ok();
    }

    Ok(())
}

#[laravel::test]
async fn settings_is_for_people_who_signed_in(app: Application) {
    app.get("/settings").await.assert_redirect_to("/");
}
