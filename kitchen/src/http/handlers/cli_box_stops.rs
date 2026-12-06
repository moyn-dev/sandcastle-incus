use laravel::prelude::*;

use crate::http::cli_json;

/// `sc box stop`: starts the stop job of the person's own Box.
pub async fn store() -> Response {
    cli_json::not_built()
}
