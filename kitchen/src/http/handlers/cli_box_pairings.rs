use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::pairing::{self, Refusal};
use crate::actions::visibility::Viewer;
use crate::http::cli_json;
use crate::models::User;

/// `sc box pair`: asks a running Box for a new pairing link, for a person who reaches the Box, as
/// the pairing page's button does. The answer carries the link's token; nothing here logs it.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let record = Viewer::new(cli_json::source(&token), &user)
        .find_reachable_box(&machine)
        .await?;
    let machine = record.machine.clone();

    Ok(match pairing::ask(record, &user).await? {
        Ok(links) => {
            let body = json!({
                "pairing_url": links.pairing_url,
                "app_link": links.app_link,
                "minutes_left": links.minutes_left(),
            });
            (StatusCode::CREATED, Json(body)).into_response()
        }
        Err(refusal) => {
            let message = refusal.message(&machine);
            match refusal {
                Refusal::Unfinished { job, kind } => {
                    let body = json!({ "error": message, "job": job, "kind": kind });
                    (StatusCode::CONFLICT, Json(body)).into_response()
                }
                Refusal::NotRunning => cli_json::error(StatusCode::CONFLICT, &message),
                Refusal::SandcastleSilent => cli_json::error(StatusCode::SERVICE_UNAVAILABLE, &message),
                Refusal::NoLink => cli_json::error(StatusCode::BAD_GATEWAY, &message),
            }
        }
    })
}
