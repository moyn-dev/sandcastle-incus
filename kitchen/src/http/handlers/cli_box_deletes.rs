use laravel::prelude::*;

use crate::http::cli_json;

/// `sc box delete`: starts the delete job of the person's own Box.
pub async fn destroy() -> Response {
    cli_json::not_built()
}
