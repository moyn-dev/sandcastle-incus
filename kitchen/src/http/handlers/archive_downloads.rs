use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::storage::{self, FileResponse};

use crate::http::handlers::archives::readable;
use crate::models::User;

/// The archive file itself, as a download.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<FileResponse> {
    let archive = readable(&session, &user, id).await?;

    Ok(storage::download(&archive.path())?
        .name(&archive.file)
        .content_type("application/zstd"))
}
