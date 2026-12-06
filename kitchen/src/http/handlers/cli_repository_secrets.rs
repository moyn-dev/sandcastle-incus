use laravel::prelude::*;

use crate::http::cli_json;

/// `sc kitchen secret list`: a repository's secrets by name, never a value.
pub async fn index() -> Response {
    cli_json::not_built()
}

/// `sc kitchen secret set`: sets one secret's value.
pub async fn update() -> Response {
    cli_json::not_built()
}

/// `sc kitchen secret unset`: removes one secret's value.
pub async fn destroy() -> Response {
    cli_json::not_built()
}
