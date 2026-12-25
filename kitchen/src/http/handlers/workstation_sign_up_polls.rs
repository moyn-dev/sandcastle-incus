use laravel::prelude::*;
use serde_json::json;

use crate::actions::workstation_sign_ups::{self, Poll};

#[laravel::input]
pub struct SignUpPoll {
    secret: Option<String>,
}

/// The machine asks whether its sign-up was approved. The key comes once.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let secret = request
        .parse::<SignUpPoll>()
        .ok()
        .and_then(|input| input.secret)
        .unwrap_or_default();
    let poll = if secret.is_empty() {
        Poll::Unknown
    } else {
        workstation_sign_ups::poll(&secret).await?
    };

    Ok(match poll {
        Poll::Pending => Json(json!({ "state": "pending" })).into_response(),
        Poll::Approved {
            login,
            workstation,
            key,
        } => (
            [("Cache-Control", "no-store")],
            Json(json!({
                "state": "approved",
                "key": key,
                "workstation": { "id": workstation.workstation_id(), "name": workstation.name },
                "login": login,
            })),
        )
            .into_response(),
        Poll::Gone => (
            StatusCode::GONE,
            Json(json!({ "error": "The sign-up expired or was collected. Start it again." })),
        )
            .into_response(),
        Poll::Unknown => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "There is no such sign-up. Start it again." })),
        )
            .into_response(),
    })
}
