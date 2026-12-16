use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::stop;
use crate::http::list_page::{self, FromList};
use crate::models::User;

/// The launcher stops their Box, in a queued job. What was found of its work is noted on its
/// record and in the job's log. From a list the person stays on it.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
    Valid(form): Valid<FromList>,
) -> laravel::Result<Response> {
    let record = match list_page::launchers_box(&session, &user, &machine, form.page).await? {
        Ok(record) => record,
        Err(refused) => return Ok(refused.into_response()),
    };

    let redirect = match stop::start(&user, &record).await? {
        Ok(job) => list_page::after_start(form.page, &job, None),
        Err(job) => list_page::after_start(
            form.page,
            &job,
            Some(format!("{} has an unfinished job already.", job.machine)),
        ),
    };
    Ok(redirect.into_response())
}
