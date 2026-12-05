use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::storage::{self, FileResponse};

use crate::http::handlers::archives::readable;
use crate::models::User;

/// The archive file itself, as a download: the Box's own files, not redacted. So it is for
/// those who reach a Box, its launcher and whoever can write to its repository. To a person who
/// only reads the archive's pages there is no download.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<FileResponse> {
    let (archive, access) = readable(&session, &user, id).await?;
    if !access.can_reach() {
        return Err(laravel::abort(404));
    }

    Ok(storage::download(&archive.path())?
        .name(&archive.file)
        .content_type("application/zstd"))
}
