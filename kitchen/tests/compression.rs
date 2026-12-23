//! The Kitchen's pages and JSON go out compressed when the browser takes it (#567).

mod support;

use laravel::process;
use laravel::testing::prelude::*;
use support::cli::*;

#[laravel::test(app = simulated_app)]
async fn the_dashboard_and_a_boxs_status_go_out_compressed_when_asked(app: Application) -> laravel::Result<()> {
    let _processes = process::fake().prevent_stray_processes();
    let ada = sign_in(&app, &Person::new("ada").writes("moyn-dev/demo")).await;
    launched_box("ada", "demo", 1).await?;

    for (encoding, path) in [("gzip", "/"), ("br", "/boxes/ada-demo-1/status")] {
        app.get(path)
            .header("accept-encoding", encoding)
            .with_cookies_from(&ada)
            .await
            .assert_ok()
            .assert_header("content-encoding", encoding);
    }
    // Without the header the answer is as it was.
    app.get("/boxes/ada-demo-1/status")
        .with_cookies_from(&ada)
        .await
        .assert_ok()
        .assert_header_missing("content-encoding")
        .assert_json(serde_json::json!({ "pull": null }));

    Ok(())
}
