use laravel::prelude::*;
use serde_json::json;

use crate::actions::cli::{self, Poll};

#[laravel::input]
pub struct SignInPoll {
    secret: Option<String>,
}

/// `sc` asks whether its sign-in was approved. The approved answer comes once.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let secret = request
        .parse::<SignInPoll>()
        .ok()
        .and_then(|input| input.secret)
        .unwrap_or_default();
    let poll = if secret.is_empty() {
        Poll::Unknown
    } else {
        cli::poll(&secret).await?
    };

    Ok(match poll {
        Poll::Pending => Json(json!({ "state": "pending" })).into_response(),
        Poll::Approved { login, token } => {
            let mut answer = json!({ "state": "approved", "login": login });
            if let Some(token) = token {
                answer["token"] = token.into();
            }
            Json(answer).into_response()
        }
        Poll::RateLimited(limited) => (
            StatusCode::FAILED_DEPENDENCY,
            Json(json!({ "error": limited.sentence() })),
        )
            .into_response(),
        Poll::Expired => (
            StatusCode::GONE,
            Json(json!({ "error": "The sign-in expired before it was approved. Start it again." })),
        )
            .into_response(),
        Poll::Unknown => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "There is no such sign-in. Start it again." })),
        )
            .into_response(),
    })
}
