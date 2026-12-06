use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::boxes::{self, Access};
use crate::actions::delete::{self, Started};
use crate::actions::github::GitHubSource;
use crate::http::handlers::jobs as job_pages;
use crate::models::{BoxRecord, User};

/// The launcher deletes their Box. Its sessions are archived first, in a queued job; the
/// person is taken to that job's page.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Response> {
    let record = launchers_box(&session, &user, &machine).await?;

    match delete::start(&user, &record).await? {
        Started::Deleting(job) => Ok(redirect!(job_pages::show, job.id).into_response()),
        Started::Busy(job) => Ok(redirect!(job_pages::show, job.id)
            .with(
                "status",
                format!("{} has an unfinished job already. This is it.", job.machine),
            )
            .into_response()),
    }
}

/// The Box's record, for its launcher. Someone else who sees the Box is refused; to anyone else
/// there is no Box.
pub async fn launchers_box(session: &Session, user: &User, machine: &str) -> laravel::Result<BoxRecord> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .or_abort(404)?;
    match boxes::access(
        GitHubSource::Session(session),
        user,
        record.user_id,
        &record.target()?.repository,
    )
    .await?
    {
        Access::Launcher => Ok(record),
        Access::Writer | Access::Reader => Err(laravel::abort(403)),
        Access::None => Err(laravel::abort(404)),
    }
}
