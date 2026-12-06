use laravel::prelude::*;

use crate::http::cli_json;

/// `sc box session list`: a Box's live agent sessions.
pub async fn index() -> Response {
    cli_json::not_built()
}

/// `sc box session show`: one live session, from an offset on.
pub async fn show() -> Response {
    cli_json::not_built()
}
