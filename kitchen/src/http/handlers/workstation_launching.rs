//! Whether a Workstation's MCP access may launch Boxes, and how many of its Boxes may run or
//! launch at once (ADR-0009, decision 19). A launch reads both again, so a change holds at the
//! next request.

use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;

use super::workstations::own;
use crate::models::User;

#[laravel::input]
#[validate(authenticated)]
pub struct Launching {
    /// Required: a request that leaves it out must not switch launching off.
    #[validate(required)]
    launch: bool,
    /// At most `workstation_mcp::MOST_BOXES`.
    #[validate(required, min_value(1), max_value(20))]
    box_limit: i64,
}

pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(workstation): Params<String>,
    Valid(form): Valid<Launching>,
) -> laravel::Result<Redirect> {
    let mut workstation = own(&user, &workstation).await?;
    update!(workstation {
        mcp_launch: form.launch,
        box_limit: form.box_limit,
    })
    .await?;

    let status = if form.launch {
        format!(
            "{} {} may launch Boxes through its MCP access, while fewer than {} of its Boxes run or launch.",
            workstation.workstation_id(),
            workstation.name,
            form.box_limit
        )
    } else {
        format!(
            "{} {} launches no Box through its MCP access now.",
            workstation.workstation_id(),
            workstation.name
        )
    };
    Ok(Redirect::to("/settings").with("status", status))
}
