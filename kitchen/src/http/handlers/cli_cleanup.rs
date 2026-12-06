use laravel::prelude::*;

use crate::http::cli_json;

/// `sc kitchen cleanup show`: Cleanup's mode, rules, runs and outlook per Box.
pub async fn show() -> Response {
    cli_json::not_built()
}
