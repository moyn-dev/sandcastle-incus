//! A launch from the field on a list of Boxes (#421): the pasted link is launched at once and
//! the person stays on the list. `/go` still opens a target's launch page.

use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::prelude::*;

use crate::actions::launch as targets;
use crate::config::github::GitHub;
use crate::http::handlers::launch;
use crate::http::list_page::ListPage;
use crate::models::User;

#[laravel::input]
#[validate(authenticated)]
pub struct PastedLaunch {
    url: Option<String>,
    #[serde(rename = "return")]
    page: ListPage,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    github: Section<GitHub>,
    Valid(form): Valid<PastedLaunch>,
) -> laravel::Result<Response> {
    let org = github.org.as_deref().unwrap_or_default();
    let github_url = &laravel::config().social.github_url;

    match targets::pasted(form.url.as_deref().unwrap_or_default(), github_url, org) {
        Ok(target) if target.repository.owner().eq_ignore_ascii_case(org) => {
            launch::launch(&user, &session, target, Some(form.page), None, None).await
        }
        Ok(target) => Ok(form
            .page
            .back()
            .with("status", launch::not_found(&target))
            .into_response()),
        Err(error) => Ok(form.page.back().with("status", error.to_string()).into_response()),
    }
}
