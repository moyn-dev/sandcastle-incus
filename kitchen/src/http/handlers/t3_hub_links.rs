use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::sc::{self, MachineState};
use crate::actions::{reach, t3_hub};
use crate::models::{BoxRecord, User};

const NO_HUB: &str = "Choose your T3 hub first.";

/// Links one of the person's own Boxes into their hub, or links it again: a broken link is
/// replaced. Anyone else's Box is refused by `t3_hub::link`. It runs in the request and takes a
/// few seconds.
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
    let Ok(machines) = sc::machines().await else {
        return Ok(back(
            "Sandcastle did not answer, so nothing was unlinked. Try again.".to_owned(),
        ));
    };
    // `sc connect` starts a stopped Box: a hub that is not running is not asked.
    if !machines
        .iter()
        .any(|listed| listed.name == record.machine && listed.state == MachineState::Running)
    {
        return Ok(back(format!(
            "{} is not running. Launch it again to start it.",
            record.machine
        )));
    }
    let Some(origin) = machines
        .iter()
        .find(|listed| listed.name == spoke.machine)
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
