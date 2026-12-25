use laravel::prelude::*;
use serde_json::json;

use crate::actions::workstation_sign_ups;

/// How often the machine polls, in seconds.
const INTERVAL: u64 = 2;

#[laravel::input]
pub struct NewSignUp {
    hostname: Option<String>,
    t3_version: Option<String>,
}

/// A machine starts a Workstation sign-up (ADR-0009, decision 3). The answer has no URL with the
/// code filled in: the person types it.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let input = request.parse::<NewSignUp>().ok();
    let hostname = input
        .as_ref()
        .and_then(|input| input.hostname.clone())
        .unwrap_or_default();
    let t3_version = input.and_then(|input| input.t3_version).unwrap_or_default();

    let begun = workstation_sign_ups::begin(&hostname, &t3_version, &request.ip().to_string()).await?;
    let sign_up = &begun.sign_up;
    let app_url = laravel::config().app.url.trim_end_matches('/').to_owned();

    // The answer carries the polling secret.
    Ok((
        [("Cache-Control", "no-store")],
        Json(json!({
            "user_code": sign_up.user_code,
            "secret": begun.secret,
            "url": format!("{app_url}/settings/workstations/approve"),
            "interval": INTERVAL,
            "expires_in": sign_up.expires_at.as_second() - sign_up.created_at.as_second(),
        })),
    )
        .into_response())
}
