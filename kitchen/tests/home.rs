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
