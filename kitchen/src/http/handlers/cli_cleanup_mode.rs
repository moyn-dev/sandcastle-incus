use laravel::prelude::*;

use crate::http::cli_json;

/// `sc kitchen cleanup set-mode`: sets Cleanup's mode, for a Kitchen admin.
pub async fn update() -> Response {
    cli_json::not_built()
}
