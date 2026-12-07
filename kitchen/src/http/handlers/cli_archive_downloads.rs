use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::storage::FileResponse;

use crate::actions::archives;
use crate::http::cli_json;
use crate::http::handlers::archive_downloads::file;
use crate::models::User;

/// `sc box archive download`: the archive as one file, for a person who reaches the Box.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<u64>,
    request: Request,
) -> laravel::Result<FileResponse> {
    let token = cli_json::token(&request).await?;
    let archive = archives::downloadable(cli_json::source(&token), &user, id).await?;

    file(&archive)
}
