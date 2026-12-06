use laravel::prelude::*;

use crate::http::cli_json;

/// `sc box archive download`: the archive as one file, for a person who reaches the Box.
pub async fn show() -> Response {
    cli_json::not_built()
}
