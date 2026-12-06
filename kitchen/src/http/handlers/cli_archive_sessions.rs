use laravel::prelude::*;

use crate::http::cli_json;

/// `sc box archive session`: one archived session, redacted.
pub async fn show() -> Response {
    cli_json::not_built()
}
