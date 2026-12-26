//! A Workstation's MCP token in Settings (ADR-0009, decision 2): make one, which replaces the one
//! it had, or remove it. The token is in the answer to the browser that made it and nowhere else:
//! no prop, no flash, no session.

use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use super::workstations::own;
use crate::actions::workstation_mcp;
use crate::models::User;

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params(workstation): Params<String>,
) -> laravel::Result<Response> {
    let workstation = own(&user, &workstation).await?;
    let token = workstation_mcp::make(&workstation).await?;

    Ok((
        [("Cache-Control", "no-store")],
        Json(json!({ "workstation": workstation.workstation_id(), "token": token })),
    )
        .into_response())
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(workstation): Params<String>,
) -> laravel::Result<Redirect> {
    let workstation = own(&user, &workstation).await?;
    workstation_mcp::remove(&workstation).await?;

    Ok(Redirect::to("/settings").with(
        "status",
        format!(
            "{} {} has no MCP token now; the one it had no longer works.",
            workstation.workstation_id(),
            workstation.name
        ),
    ))
}
