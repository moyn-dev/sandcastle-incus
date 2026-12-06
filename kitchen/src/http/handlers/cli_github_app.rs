use laravel::prelude::*;

use crate::http::cli_json;

/// `sc kitchen github-app`: the Kitchen's GitHub App status, for a Kitchen admin.
pub async fn show() -> Response {
    cli_json::not_built()
}
