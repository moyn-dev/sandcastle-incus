use laravel::prelude::*;

use crate::http::cli_json;

/// `sc kitchen cleanup run <box>`: runs Cleanup for one Box it gave up on.
pub async fn store() -> Response {
    cli_json::not_built()
}
