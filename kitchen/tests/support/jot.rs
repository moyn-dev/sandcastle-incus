use laravel::http::client;
use serde_json::json;

pub fn identities(ids: impl IntoIterator<Item = &'static str>) -> client::HttpFake {
    let identities = ids
        .into_iter()
        .fold(client::sequence(), |answers, id| answers.push(json!({"id": id})));
    client::fake()
        .with(
            "https://jot.moyn.dev/_api/auth/automation-token",
            json!({"access_token": "jot-access"}),
        )
        .with("https://jot.moyn.dev/_api/whoami", identities)
        .prevent_stray_requests()
}
