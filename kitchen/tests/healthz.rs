use laravel::testing::prelude::*;

#[laravel::test]
async fn healthz_answers_the_built_version_and_commit(app: Application) {
    app.get("/healthz").await.assert_ok().assert_json(json!({
        "status": "ok",
        "version": option_env!("KITCHEN_VERSION").unwrap_or("dev"),
        "commit": option_env!("KITCHEN_COMMIT").unwrap_or("unknown"),
    }));
}

#[laravel::test]
async fn healthz_starts_no_session(app: Application) {
    let response = app.get("/healthz").await;

    response.assert_ok();
    assert!(response.headers().get("set-cookie").is_none());
}
