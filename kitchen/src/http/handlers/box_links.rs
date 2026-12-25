//! A Box's Link to, changed on its card (ADR-0009, decision 5). Only the launcher sets it: the
//! choice names the launcher's own Workstations.

use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::launch::LINK_KIND;
use crate::actions::workstations;
use crate::http::handlers::launch;
use crate::http::list_page::ListPage;
use crate::models::{BoxRecord, User};

#[laravel::input]
#[validate(authenticated)]
pub struct BoxLink {
    #[validate(required)]
    link_to: String,
    #[serde(rename = "return")]
    page: Option<ListPage>,
}

/// Sets the Box's choice and reconciles the Box. Another person's Box, seen or not, is a `404`:
/// asking GitHub whether they see it would tell them nothing they may do here.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    Valid(form): Valid<BoxLink>,
) -> laravel::Result<Redirect> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine.as_str()))
        .await?
        .filter(|record| record.user_id == user.id)
        .or_abort(404)?;
    // A Box for a link is on no Workstation's list (#613), so it has no Link to to change.
    (record.kind != LINK_KIND).then_some(()).or_abort(422)?;
    let choice = launch::link_to(&user, Some(&form.link_to)).await?.or_abort(422)?;
    workstations::choose(&record, choice).await?;

    let page = form.page.unwrap_or(ListPage::Home);
    Ok(page.back().with(
        "status",
        format!(
            "{} {}: Link to is {}.",
            record.box_id(),
            record.machine,
            form.link_to.trim()
        ),
    ))
}
