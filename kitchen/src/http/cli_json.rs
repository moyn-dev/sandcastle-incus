//! What every `/api/cli` handler answers `sc` with when it does not answer with the thing asked
//! for. An error body is `{"error": "<a sentence a person reads>"}`; three errors carry more
//! ([`github_token_needed`], [`busy`], [`invalid`]).

use laravel::prelude::*;
use serde_json::json;

use crate::actions::cli;
use crate::actions::github::GitHubSource;
use crate::models::{CliToken, Job};

/// Under this path every answer is JSON for `sc`.
const PREFIX: &str = "/api/cli/";

pub fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// `428`: the request needs a GitHub token and the CLI token has none. `sc` renews its grant
/// through the browser and asks again.
pub fn github_token_needed() -> Response {
    error(StatusCode::PRECONDITION_REQUIRED, "github_token_needed")
}

/// `409`: the Box has an unfinished job already. `sc` follows that job instead.
pub fn busy(job: &Job) -> Response {
    let body = json!({
        "error": format!("{} has an unfinished job already.", job.machine),
        "job": job.id,
        "kind": job.kind,
    });

    (StatusCode::CONFLICT, Json(body)).into_response()
}

/// `422`: `field` of the request is not acceptable, for the reason in `message`.
pub fn invalid(field: &str, message: &str) -> Response {
    let body = json!({ "error": message, "field": field });

    (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
}

/// `501`: the route is part of the contract and its handler is not written yet.
pub fn not_built() -> Response {
    error(StatusCode::NOT_IMPLEMENTED, "not built yet")
}

/// The CLI token the request presented. The guard let the request in with it, so it is there.
pub async fn token(request: &Request) -> laravel::Result<CliToken> {
    cli::presented(request).await?.or_abort(401)
}

/// The source a `cli_*` handler hands to every finder that takes one.
pub fn source(token: &CliToken) -> GitHubSource<'_> {
    GitHubSource::Cli(token)
}

/// `GitHubTokenNeeded` on an `/api/cli` route, wherever a finder returned it: a `428`.
pub fn needs_github(request: &Request) -> Option<Response> {
    request.path().starts_with(PREFIX).then(github_token_needed)
}

/// A `403` or `404` the framework rendered for an `/api/cli` route (a finder's `abort`), in the
/// shape above. Anything else stays as it is.
pub fn shaped(response: Response, failed: &laravel::Error, request: &Request) -> Response {
    if !request.path().starts_with(PREFIX) {
        return response;
    }
    let said = failed.to_string();
    match response.status() {
        StatusCode::NOT_FOUND if said == "Not Found" => {
            error(StatusCode::NOT_FOUND, "There is no such thing, or you may not see it.")
        }
        StatusCode::FORBIDDEN if said == "Forbidden" => {
            error(StatusCode::FORBIDDEN, "You see this, and you may not do that to it.")
        }
        status @ (StatusCode::NOT_FOUND | StatusCode::FORBIDDEN) => error(status, &said),
        _ => response,
    }
}
