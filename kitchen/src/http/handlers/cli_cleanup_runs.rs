use laravel::prelude::*;

use crate::http::cli_json;

/// `sc kitchen cleanup run`: runs Cleanup now, for a Kitchen admin.
pub async fn store() -> Response {
    cli_json::not_built()
}
