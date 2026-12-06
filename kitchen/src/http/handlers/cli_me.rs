use laravel::prelude::*;

use crate::http::cli_json;

/// `sc kitchen status`: who the CLI token is of, and whether a GitHub grant is at hand.
pub async fn show() -> Response {
    cli_json::not_built()
}
