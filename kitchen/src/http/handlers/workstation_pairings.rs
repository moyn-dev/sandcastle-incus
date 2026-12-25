use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};
use serde_json::json;

use crate::actions::workstation_boxes::{self, BUSY_LIMIT_RETRY_SECONDS, RETRY_SECONDS, Refusal};
use crate::actions::workstation_keys;

#[laravel::input]
pub struct PairingAsk {
    renew: Option<bool>,
}

/// A pairing code for a Box on the Workstation's list (ADR-0009, decision 10). The code goes
/// into this body and nowhere else.
pub async fn store(Params(word): Params<String>, request: Request) -> laravel::Result<Response> {
    let workstation = workstation_keys::current(&request).await?;
    rate_limit::attempt(
        &format!("workstation-pairings:{}", workstation.id),
        Limit::per_minute(10),
    )
    .await??;
    let renew = request
        .parse::<PairingAsk>()
        .ok()
        .and_then(|input| input.renew)
        .unwrap_or(false);

    Ok(match workstation_boxes::pair(&workstation, &word, renew).await? {
        Ok(paired) => (
            [("Cache-Control", "no-store")],
            Json(json!({
                "url": paired.url,
                "code": paired.code.reveal(),
                "expires_at": paired.expires_at,
            })),
        )
            .into_response(),
        Err(refusal) => refused(&word, refusal),
    })
}

fn refused(word: &str, refusal: Refusal) -> Response {
    let conflict = |error: &str, retry_after: Option<i64>| {
        let mut body = json!({ "error": error });
        if let Some(seconds) = retry_after {
            body["retry_after"] = seconds.into();
        }
        (StatusCode::CONFLICT, Json(body)).into_response()
    };
    match refusal {
        Refusal::NotOnList => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("No Box {} on this Workstation's list.", short(word)) })),
        )
            .into_response(),
        Refusal::NotRunning => conflict("not_running", None),
        Refusal::Busy => conflict("busy", Some(RETRY_SECONDS)),
        Refusal::WindowOpen { retry_after } => conflict("window_open", Some(retry_after)),
        Refusal::RelaunchNeeded => conflict("relaunch_needed", None),
        Refusal::LinksOff => conflict("links_off", None),
        Refusal::Full => (
            StatusCode::TOO_MANY_REQUESTS,
            [("Retry-After", BUSY_LIMIT_RETRY_SECONDS.to_string())],
            Json(json!({ "error": "The Kitchen makes as many pairing codes as it may at once. Try again shortly." })),
        )
            .into_response(),
        Refusal::Unanswered => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Sandcastle did not answer. Try again later." })),
        )
            .into_response(),
        Refusal::Failed => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "The Box did not make a pairing code. Try again later." })),
        )
            .into_response(),
    }
}

/// The asked Box as the answer repeats it: whatever was asked, the same for every Box not on the
/// list, cut short and without control characters.
fn short(word: &str) -> String {
    word.chars().filter(|c| !c.is_control()).take(24).collect()
}
