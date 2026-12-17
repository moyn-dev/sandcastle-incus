use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::reach::{self, TokenFrom};
use crate::actions::sc::{self, MachineState};
use crate::actions::t3_hub::{self, HubLink};
use crate::http::handlers::t3_hub_links::back;
use crate::models::{BoxRecord, User};

/// "Link all my Boxes": links every running Box of the person's that has an HTTPS address and is
/// not linked into their hub, or whose link is broken. One `sc ls` and one read of the hub's links
/// first, so a Box that is linked is not asked for a code.
pub async fn store(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Redirect> {
    let Some((hub, record)) = t3_hub::hub_of(&user).await? else {
        return Ok(back("Choose your T3 hub first.".to_owned()));
    };
    let Ok(machines) = sc::machines().await else {
        return Ok(back(
            "Sandcastle did not answer, so nothing was linked. Try again.".to_owned(),
        ));
    };
    // `sc connect` starts a stopped Box: a hub that is not running is not asked.
    if !machines
        .iter()
        .any(|machine| machine.name == record.machine && machine.state == MachineState::Running)
    {
        return Ok(back(format!(
            "{} is not running. Launch it again to start it.",
            record.machine
        )));
    }
    let links = match t3_hub::links(&record).await {
        Ok(links) => links,
        Err(error) => return Ok(back(error.to_string())),
    };

    let own = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(user.id) & BoxRecord::id.ne(record.id))
        .get()
        .await?;
    let mut tried = 0;
    let mut linked = 0;
    let mut first_refusal = None;
    for spoke in own {
        let Some(origin) = machines
            .iter()
            .find(|machine| machine.name == spoke.machine && machine.state == MachineState::Running)
            .and_then(t3_hub::https_origin)
        else {
            continue;
        };
        if !matches!(
            t3_hub::state_of(&links, &origin),
            HubLink::NotLinked | HubLink::Broken { .. }
        ) {
            continue;
        }
        if reach::lost(&user, &spoke, TokenFrom::Request(GitHubSource::Session(&session)))
            .await?
            .is_some()
        {
            continue;
        }
        tried += 1;
        match t3_hub::link(&record, &spoke, hub.access).await? {
            Ok(_) => linked += 1,
            Err(refusal) => {
                first_refusal.get_or_insert_with(|| refusal.message());
            }
        }
    }

    Ok(back(match (tried, first_refusal) {
        (0, _) => "Every running Box of yours with an HTTPS address is linked already.".to_owned(),
        (_, None) => format!("Linked {linked} of your Boxes into {}.", record.machine),
        (_, Some(refusal)) => format!("Linked {linked} of {tried} Boxes into {}. {refusal}", record.machine),
    }))
}
