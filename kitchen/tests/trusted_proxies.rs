use laravel::testing::prelude::*;
use serde_json::Value;

/// The page a guest asked for, which the Kitchen sends them back to after sign-in.
async fn intended(app: &Application, from: [u8; 4]) -> String {
    let response = app
        .get("/moyn-dev/kitchen/issues/7")
        .with_ip(from)
        .header("x-forwarded-proto", "https")
        .header("x-forwarded-host", "kitchen.example.dev")
        .await;
    response.assert_redirect_to("/");

    response
        .session("url.intended")
        .and_then(Value::as_str)
        .expect("an intended URL")
        .to_owned()
}

#[laravel::test]
async fn the_tunnel_connector_on_loopback_says_the_request_was_https(app: Application) {
    assert_eq!(
        intended(&app, [127, 0, 0, 1]).await,
        "https://kitchen.example.dev/moyn-dev/kitchen/issues/7"
    );
}

#[laravel::test]
async fn a_caller_that_is_not_the_connector_is_not_believed(app: Application) {
    let intended = intended(&app, [10, 0, 0, 1]).await;

    assert!(intended.starts_with("http://"), "{intended}");
    assert!(!intended.contains("kitchen.example.dev"), "{intended}");
}
