use laravel::prelude::*;

use crate::http::cli_json;

/// `sc box archive show`: a deleted Box's archive and its sessions.
pub async fn show() -> Response {
    cli_json::not_built()
}
