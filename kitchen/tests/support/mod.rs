#[allow(dead_code)]
pub mod activity_home;
pub mod cli;
pub mod github_app;
#[allow(dead_code)]
pub mod jot;
pub mod logs;
#[allow(dead_code)]
pub mod sessions;
#[allow(dead_code)]
pub mod stats;
pub mod workstations;

/// The hash the Kitchen keeps of a Box's renewal secret: lower-case hex SHA-256.
#[allow(dead_code)]
pub fn hash(secret: &str) -> String {
    use sha2::{Digest, Sha256};

    Sha256::digest(secret)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `path`, a Box's status, once the Kitchen has GitHub's answer for it or knows GitHub failed: a
/// status it is still asking GitHub for behind the answer (`refreshing`, #567) is asked again.
#[allow(dead_code)]
pub async fn answered(
    app: &laravel::Application,
    browser: &laravel::testing::TestResponse,
    path: &str,
) -> laravel::testing::TestResponse {
    use laravel::testing::prelude::*;

    for _ in 0..1000 {
        let status = app.get(path).with_cookies_from(browser).await;
        let json: serde_json::Value = serde_json::from_str(&status.text()).unwrap_or_default();
        if json["refreshing"] != true || json["stale"] == true {
            return status;
        }
        laravel::task::sleep(10.milliseconds()).await;
    }
    panic!("{path} stayed refreshing");
}
