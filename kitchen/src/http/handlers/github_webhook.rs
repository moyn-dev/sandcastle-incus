use laravel::prelude::*;

use crate::actions::github_app::{self, Handled};

/// GitHub delivers the App's webhooks here. The signature, made with the App's webhook secret,
/// is the credential: a delivery without a good one changes nothing.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let Some(app) = github_app::stored().await? else {
        return Err(laravel::abort(404));
    };
    let body = request.content().or_abort(400)?;
    if !github_app::signed(&app.webhook_secret, body, request.header("x-hub-signature-256")) {
        return Ok((StatusCode::UNAUTHORIZED, "The signature does not match.\n").into_response());
    }
    let event = request.header("x-github-event").or_abort(400)?;

    Ok(match github_app::handle(event, body).await? {
        Ok(Handled::Boxes(boxes)) => (StatusCode::OK, format!("{event}: {boxes} Boxes updated\n")).into_response(),
        Ok(Handled::Installation) => (StatusCode::OK, format!("{event}: recorded\n")).into_response(),
        Ok(Handled::Ignored) => (StatusCode::ACCEPTED, format!("{event}: ignored\n")).into_response(),
        Err(_) => (
            StatusCode::BAD_REQUEST,
            format!("{event}: not the payload GitHub sends\n"),
        )
            .into_response(),
    })
}
