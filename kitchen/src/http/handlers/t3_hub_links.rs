use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::{reach, sc, t3_hub};
use crate::models::{BoxRecord, User};

const NO_HUB: &str = "Choose your T3 hub first.";

/// Links one Box the person reaches into their hub, or links it again: a broken link is replaced.
/// It runs in the request and takes a few seconds.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Redirect> {
    let spoke = reach::find_box(GitHubSource::Session(&session), &user, &machine).await?;
    let Some((hub, record)) = t3_hub::hub_of(&user).await? else {
        return Ok(back(NO_HUB.to_owned()));
    };

    Ok(back(match t3_hub::link(&record, &spoke, hub.access).await? {
        Ok(_) => format!("{} is linked into your T3 hub {}.", spoke.machine, record.machine),
        Err(refusal) => refusal.message(),
    }))
}

/// Ends the hub's link to a Box. The hub is the person's own, so a Box they no longer reach can
/// still be unlinked from it.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
) -> laravel::Result<Redirect> {
    let spoke = BoxRecord::first_where(BoxRecord::machine.eq(&machine))
        .await?
        .or_abort(404)?;
    let Some((_, record)) = t3_hub::hub_of(&user).await? else {
        return Ok(back(NO_HUB.to_owned()));
    };
    let Some(origin) = sc::machines()
        .await
        .ok()
        .and_then(|machines| machines.into_iter().find(|listed| listed.name == spoke.machine))
        .as_ref()
        .and_then(t3_hub::https_origin)
    else {
        return Ok(back(format!(
            "Sandcastle does not list {} with an HTTPS address, so its link was not found.",
            spoke.machine
        )));
    };

    Ok(back(match t3_hub::unlink(&record, &origin).await {
        Ok(true) => format!("{} is unlinked from your T3 hub.", spoke.machine),
        Ok(false) => format!("{} was not linked into your T3 hub.", spoke.machine),
        Err(error) => error.to_string(),
    }))
}

pub(super) fn back(status: String) -> Redirect {
    Redirect::to("/t3-hub").with("status", status)
}
