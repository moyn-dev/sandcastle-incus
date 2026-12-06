use laravel::prelude::*;

use crate::http::cli_json;

/// `sc box list`: the Boxes of one view, as the Box list page shows them.
pub async fn index() -> Response {
    cli_json::not_built()
}

/// `sc box show` and `sc box log`: one Box, its launch job and the pairing links the person asked for.
pub async fn show() -> Response {
    cli_json::not_built()
}
