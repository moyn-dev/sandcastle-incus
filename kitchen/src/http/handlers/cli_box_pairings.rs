use laravel::prelude::*;

use crate::http::cli_json;

/// `sc box pair`: asks a running Box for a new pairing link.
pub async fn store() -> Response {
    cli_json::not_built()
}
