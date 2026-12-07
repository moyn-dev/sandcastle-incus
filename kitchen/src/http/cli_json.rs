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

/// A `404`, `403` or `409` the framework rendered for an `/api/cli` route, in the shape above: a
/// finder's plain `abort`, a refusal that carries its own words (`abort_with`), and a policy's
/// `authorize`. The framework's own shape is `{"message": …}`. So is a `500` whose cause is a
/// stored value that cannot be decrypted ([`UNDECRYPTABLE`]); any other `500` stays the
/// framework's.
///
/// `sc` prints the sentence, so it is the refusal's own words or a fixed sentence, never words
/// written for the developer ([`own_words`]).
pub fn shaped(response: Response, failed: &laravel::Error, request: &Request) -> Response {
    if !request.path().starts_with(PREFIX) {
        return response;
    }
    let status = response.status();
    match (status, own_words(failed).as_deref()) {
        (StatusCode::NOT_FOUND, None | Some("Not Found")) => {
            error(status, "There is no such thing, or you may not see it.")
        }
        (StatusCode::FORBIDDEN, None | Some("Forbidden")) => {
            error(status, "You see this, and you may not do that to it.")
        }
        (StatusCode::CONFLICT, None) => error(status, "That cannot be done now."),
        (StatusCode::NOT_FOUND | StatusCode::FORBIDDEN | StatusCode::CONFLICT, Some(words)) => error(status, words),
        (StatusCode::INTERNAL_SERVER_ERROR, _) if undecryptable(failed) => error(status, UNDECRYPTABLE),
        _ => response,
    }
}

/// What `sc` prints when the Kitchen cannot decrypt a value it stores, which is what an `APP_KEY`
/// change without `APP_PREVIOUS_KEYS` leaves behind. A session is then not shown at all, because
/// the Kitchen cannot redact a value it cannot read.
pub const UNDECRYPTABLE: &str = "The Kitchen cannot decrypt a value it stores, so it shows nothing here. An operator \
                                 must put the key the value was written with into APP_PREVIOUS_KEYS.";

/// Whether a stored value that could not be decrypted is among the error's causes. An `Encrypted`
/// column's failure reaches here inside the database's decoding error, boxed in a type of the
/// framework's that is not public, so a cause is known by what it says and not by its type.
fn undecryptable(failed: &laravel::Error) -> bool {
    use laravel::crypt::DecryptError::{Failed, InvalidMac, InvalidPayload};

    let says = [InvalidPayload, InvalidMac, Failed].map(|cause| cause.to_string());

    failed.chain().any(|cause| says.contains(&cause.to_string()))
}

/// The error's message, when the error is a refusal and nothing else: `Error::context` puts its
/// words for the developer in front, and an error that wraps another speaks of that one. Either
/// is more than one error in the chain, and then the answer is a fixed sentence.
fn own_words(failed: &laravel::Error) -> Option<String> {
    let mut chain = failed.chain();
    let only = chain.next()?;

    chain.next().is_none().then(|| only.to_string())
}
