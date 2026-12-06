use laravel::prelude::*;

use crate::http::cli_json;

/// `sc kitchen job list`: the jobs the person sees, running first.
pub async fn index() -> Response {
    cli_json::not_built()
}
