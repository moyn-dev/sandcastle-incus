//! A launch from the field on a list of Boxes (#421): the pasted link is launched at once and
//! the person stays on the list. `/go` still opens a target's launch page.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::launch::{self as targets, Which};
use crate::actions::owners;
use crate::http::handlers::launch;
use crate::http::list_page::ListPage;
use crate::models::User;

#[laravel::input]
#[validate(authenticated)]
pub struct PastedLaunch {
    url: Option<String>,
    #[serde(rename = "return")]
    page: ListPage,
    /// The header's Link to, sent only when the person chose one.
    link_to: Option<String>,
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Valid(form): Valid<PastedLaunch>,
) -> laravel::Result<Response> {
    let github_url = &laravel::config().social.github_url;

    match targets::pasted(
        form.url.as_deref().unwrap_or_default(),
        github_url,
        &owners::default_owner(),
    ) {
        Ok(target) if owners::admits(target.repository.owner()) => {
            let link = launch::link_to(&user, form.link_to.as_deref()).await?;
            let asked = launch::Asked {
                back: Some(form.page),
                thread: None,
                link,
                update_t3: false,
                which: Which::First,
            };
            launch::launch(&user, &session, target, asked).await
        }
        Ok(target) => Ok(form
            .page
            .back()
            .with("status", launch::not_found(&target))
            .into_response()),
        Err(error) => Ok(form.page.back().with("status", error.to_string()).into_response()),
    }
}
