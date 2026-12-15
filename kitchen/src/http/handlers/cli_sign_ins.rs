use laravel::prelude::*;
use serde_json::json;

use crate::actions::cli;

/// How often the CLI polls, in seconds.
const INTERVAL: u64 = 2;

#[laravel::input]
pub struct NewSignIn {
    name: Option<String>,
}

/// `sc` starts a sign-in. A valid CLI token in `Authorization: Bearer` makes it a renewal of that
/// token; any other bearer is ignored.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let name = request
        .parse::<NewSignIn>()
        .ok()
        .and_then(|input| input.name)
        .map(|name| name.trim().chars().take(100).collect::<String>())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "sc".to_owned());
    let renewing = cli::presented(&request).await?;

    let begun = cli::begin(&name, renewing.as_ref()).await?;
    let sign_in = &begun.sign_in;
    let app_url = laravel::config().app.url.trim_end_matches('/').to_owned();
    let expires_in = sign_in.expires_at.as_second() - sign_in.created_at.as_second();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "user_code": sign_in.user_code,
            "secret": begun.secret,
            "url": format!("{app_url}/cli"),
            "url_complete": format!("{app_url}/cli?code={}", sign_in.user_code),
            "interval": INTERVAL,
            "expires_in": expires_in,
        })),
    )
        .into_response())
}
