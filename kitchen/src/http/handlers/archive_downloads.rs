use laravel::auth::Authenticated;
use laravel::prelude::*;
use laravel::storage::{self, FileResponse};

use crate::actions::archives;
use crate::actions::github::GitHubSource;
use crate::models::{Archive, User};

/// The archive file itself, as a download, for those [`archives::downloadable`] lets have it.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<FileResponse> {
    let archive = archives::downloadable(GitHubSource::Session(&session), &user, id).await?;

    file(&archive)
}

/// The archive's file under its own name, for this page and for `sc box archive download`.
pub fn file(archive: &Archive) -> laravel::Result<FileResponse> {
    Ok(storage::download(&archive.path())?
        .name(&archive.file)
        .content_type("application/zstd"))
}
