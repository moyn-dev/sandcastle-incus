use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::delete::{self, Started};
use crate::http::list_page::{self, FromList};
use crate::models::User;

/// The launcher deletes their Box. Its sessions are archived first, in a queued job. From a list
/// the person stays on it and the row shows the job; otherwise they are taken to the job's page.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
    Valid(form): Valid<FromList>,
) -> laravel::Result<Response> {
    let record = match list_page::launchers_box(&session, &user, &machine, form.page).await? {
        Ok(record) => record,
        Err(refused) => return Ok(refused.into_response()),
    };

    let redirect = match delete::start(&user, &record).await? {
        Started::Deleting(job) => list_page::after_start(form.page, &job, None),
        Started::Busy(job) => list_page::after_start(
            form.page,
            &job,
            Some(format!("{} has an unfinished job already.", job.machine)),
        ),
    };
    Ok(redirect.into_response())
}
