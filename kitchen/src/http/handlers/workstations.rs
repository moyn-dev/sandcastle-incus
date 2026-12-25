//! A person's Workstations in Settings (ADR-0008): change one's access, or remove it. Each is
//! found among the person's own, so another person's is a `404`.

use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;

use crate::actions::workstation_links;
use crate::actions::workstations::{self, Access, WorkstationId};
use crate::models::{BoxRecord, User, Workstation, WorkstationLink};

#[laravel::input]
#[validate(authenticated)]
pub struct WorkstationAccess {
    #[validate(required)]
    access: Access,
}

/// What Settings says when a Workstation that could operate on Boxes loses that: revoking its
/// sessions does not undo what its agents did.
const LEFT_BEHIND: &str = "Only relaunching or deleting a Box clears what it may have left there";

pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(workstation): Params<String>,
    Valid(form): Valid<WorkstationAccess>,
) -> laravel::Result<Redirect> {
    let mut workstation = own(&user, &workstation).await?;
    let before = workstation.access;
    let operated = operated_on(&workstation).await?;
    update!(workstation { access: form.access }).await?;
    if let Err(error) = workstation_links::reconcile_person(&user).await {
        tracing::warn!(workstation = workstation.id, %error, "a Workstation's lowered access was not reconciled yet; the sweep tries again");
    }

    let mut status = format!(
        "{} {} has the access {} now.",
        workstation.workstation_id(),
        workstation.name,
        form.access.as_flag()
    );
    if before.operates() && !form.access.operates() {
        status.push_str(&format!(" {LEFT_BEHIND}{operated}."));
    }
    Ok(Redirect::to("/settings").with("status", status))
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(workstation): Params<String>,
) -> laravel::Result<Redirect> {
    let workstation = own(&user, &workstation).await?;
    let boxes = operated_on(&workstation).await?;
    workstations::remove(&workstation).await?;

    let mut status = format!(
        "{} {} is removed, and its key no longer works.",
        workstation.workstation_id(),
        workstation.name
    );
    if workstation.access.operates() {
        status.push_str(&format!(" {LEFT_BEHIND}{boxes}."));
    }
    Ok(Redirect::to("/settings").with("status", status))
}

/// The person's Workstation by its `W-<n>`, else a `404`.
async fn own(user: &User, typed: &str) -> laravel::Result<Workstation> {
    let id: WorkstationId = typed.parse().map_err(|_| laravel::abort(404))?;
    Workstation::first_where(Workstation::id.eq(id.0) & Workstation::user_id.eq(user.id))
        .await?
        .or_abort(404)
}

/// `: B-12 name, …` for each Box the Workstation was linked to at an operating level, or nothing.
async fn operated_on(workstation: &Workstation) -> laravel::Result<String> {
    let links = WorkstationLink::query()
        .filter(WorkstationLink::was_workstation.eq(workstation.id))
        .get()
        .await?;
    let mut ids: Vec<u64> = links
        .iter()
        .filter(|link| {
            workstation_links::scopes_of(link)
                .iter()
                .any(|scope| scope == "orchestration:operate")
        })
        .map(|link| link.box_id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(String::new());
    }
    let records = BoxRecord::query().filter(BoxRecord::id.is_in(ids)).get().await?;
    let named: Vec<String> = records
        .iter()
        .map(|record| format!("{} {}", record.box_id(), record.machine))
        .collect();

    Ok(format!(": {}", named.join(", ")))
}
