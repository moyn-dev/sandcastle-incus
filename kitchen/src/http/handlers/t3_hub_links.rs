use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::{reach, t3_hub, t3_hub_rows};
use crate::models::{BoxRecord, User};

const NO_HUB: &str = "Choose your T3 hub first.";

/// Links one of the person's own Boxes into their hub, or links it again: a broken link is
/// replaced. Anyone else's Box is refused by `t3_hub::link`. The link runs in the background and
/// the row says how it went (`t3_hub_rows`).
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Redirect> {
    let spoke = reach::find_box(GitHubSource::Session(&session), &user, &machine).await?;
    let Some((hub, record)) = t3_hub::hub_of(&user).await? else {
        return Ok(back(NO_HUB.to_owned()));
    };
    t3_hub_rows::link(user.id, record, spoke, hub.access).await?;

    Ok(Redirect::to("/t3-hub"))
}

/// Ends the hub's link to a Box, in the background. The hub is the person's own, so a Box they no
/// longer reach can still be unlinked from it.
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
    t3_hub_rows::unlink(user.id, record, spoke.machine).await?;

    Ok(Redirect::to("/t3-hub"))
}

pub(super) fn back(status: String) -> Redirect {
    Redirect::to("/t3-hub").with("status", status)
}
