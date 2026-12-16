//! A Kitchen in `launcher` mode (`KITCHEN_BOX_TOKEN=launcher`, #409): a Box gets its launcher's
//! own GitHub user token, renewed from the grant the Kitchen keeps, and never the refresh token.

mod support;

use laravel::testing::prelude::*;
use support::cli::*;

fn launcher_app() -> Application {
    kitchen()
        .with_envs([("KITCHEN_BOX_TOKEN", "launcher"), ("KITCHEN_ADMINS", "ada")])
        .create()
}

#[laravel::test(app = launcher_app)]
async fn the_status_and_the_github_app_page_name_the_mode(app: Application) -> laravel::Result<()> {
    let ada = Person::new("ada").reads("moyn-dev/kitchen");
    let token = cli_token(&app, &ada).await;
    let browser = sign_in(&app, &ada).await;

    get(&app, &token, "/api/cli/me")
        .await
        .assert_ok()
        .assert_json_path("box_token", "launcher");
    get(&app, &token, "/api/cli/admin/github-app")
        .await
        .assert_ok()
        .assert_json_path("box_token", "launcher");
    app.get("/admin/github-app")
        .with_cookies_from(&browser)
        .await
        .assert_ok()
        .assert_inertia()
        .component("GitHubApp/Show")
        .equals("box_token", "launcher")
        .etc();

    Ok(())
}

#[test]
#[should_panic(expected = "`KITCHEN_BOX_TOKEN` is set to `user`, which is invalid")]
fn a_kitchen_with_a_mode_it_does_not_know_does_not_start() {
    kitchen().with_env("KITCHEN_BOX_TOKEN", "user").create();
}

#[test]
fn a_mode_the_kitchen_does_not_know_is_refused() {
    use app::config::box_token::BoxTokenMode;

    assert_eq!("app".parse::<BoxTokenMode>(), Ok(BoxTokenMode::App));
    assert_eq!("launcher".parse::<BoxTokenMode>(), Ok(BoxTokenMode::Launcher));
    for unknown in ["", "App", "user", "launcher "] {
        assert!(unknown.parse::<BoxTokenMode>().is_err(), "{unknown:?}");
    }
}
