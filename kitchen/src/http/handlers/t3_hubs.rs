use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::actions::sc::{self, Machine, MachineState};
use crate::actions::t3_hub::{self, PeerLink};
use crate::models::{BoxRecord, HubAccess, T3Hub, User};

/// The T3 hub page (#445): which of the person's Boxes is their hub, how Boxes join it, and where
/// each of their Boxes stands in it. One `sc ls` and, when the hub runs, one read of its links.
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Page> {
    let own = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(user.id))
        .order_by(BoxRecord::launched_at.desc())
        .get()
        .await?;
    let hub = t3_hub::hub_of(&user).await?;
    let machines = sc::machines().await.ok();
    let listed = |name: &str| machines.iter().flatten().find(|machine| machine.name == name);
    let running = |name: &str| listed(name).is_some_and(|machine| machine.state == MachineState::Running);

    let (links, links_error) = match &hub {
        Some((_, record)) if !t3_hub::may_be_hub(user.id, record) => (None, Some(t3_hub::not_private(&record.machine))),
        Some((_, record)) if running(&record.machine) => match t3_hub::links(record).await {
            Ok(links) => (Some(links), None),
            Err(error) => (None, Some(error.to_string())),
        },
        Some((_, record)) => (
            None,
            Some(format!(
                "{} is not running, so its links are not shown.",
                record.machine
            )),
        ),
        None => (None, None),
    };

    let hub_id = hub.as_ref().map(|(_, record)| record.id);
    let mut rows: Vec<Value> = own
        .iter()
        .filter(|record| Some(record.id) != hub_id)
        .map(|record| row(record, listed(&record.machine), links.as_deref(), true))
        .collect();
    // Other people's Boxes the person linked: the hub's list names them, the record says whose.
    if let Some(links) = &links {
        let others = BoxRecord::query().filter(BoxRecord::user_id.ne(user.id)).get().await?;
        for record in others {
            let leads = listed(&record.machine)
                .and_then(t3_hub::https_origin)
                .is_some_and(|origin| t3_hub::state_of(links, &origin) != t3_hub::HubLink::NotLinked);
            if leads {
                rows.push(row(&record, listed(&record.machine), Some(links), false));
            }
        }
    }

    let candidates: Vec<Value> = own
        .iter()
        .filter(|record| t3_hub::may_be_hub(user.id, record))
        .filter(|record| running(&record.machine) || Some(record.id) == hub_id)
        .map(|record| json!({ "machine": record.machine, "label": label(record) }))
        .collect();

    Ok(inertia::render(
        "T3Hub/Show",
        props! {
            hub => hub.as_ref().map(|(hub, record)| json!({
                "machine": record.machine,
                "label": label(record),
                "auto_link": hub.auto_link,
                "access": hub.access,
                "running": running(&record.machine),
            })),
            candidates => candidates,
            accesses => HubAccess::ALL,
            boxes => rows,
            links_error => links_error,
            sandcastle_error => machines.is_none().then_some("Sandcastle did not answer, so no Box's state is shown."),
        },
    ))
}

fn label(record: &BoxRecord) -> String {
    match record.number {
        Some(number) => format!("{}/{} #{number}", record.owner, record.repo),
        None => format!("{}/{}", record.owner, record.repo),
    }
}

fn row(record: &BoxRecord, listed: Option<&Machine>, links: Option<&[PeerLink]>, mine: bool) -> Value {
    let origin = listed.and_then(t3_hub::https_origin);
    json!({
        "machine": record.machine,
        "label": label(record),
        "mine": mine,
        "running": listed.is_some_and(|machine| machine.state == MachineState::Running),
        "https": origin.is_some(),
        "link": match (links, &origin) {
            (Some(links), Some(origin)) => Some(t3_hub::state_of(links, origin)),
            _ => None,
        },
    })
}

/// The hub settings: which Box, whether a Launch links by default, and the access a link gets.
#[laravel::input]
#[validate(authenticated)]
pub struct HubSettings {
    #[validate(required)]
    machine: String,
    #[serde(default)]
    auto_link: bool,
    access: Option<HubAccess>,
}

/// Chooses the hub, or changes how Boxes join it. Only a Box of the person's that only they
/// reach may be it (`t3_hub::may_be_hub`). A hub that moves leaves no link to the person's Boxes
/// behind on the old one.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Valid(form): Valid<HubSettings>,
) -> laravel::Result<Redirect> {
    let Some(record) =
        BoxRecord::first_where(BoxRecord::machine.eq(&form.machine) & BoxRecord::user_id.eq(user.id)).await?
    else {
        invalid!(machine => "Choose one of your own Boxes as your hub.");
    };
    if !t3_hub::may_be_hub(user.id, &record) {
        invalid!(machine => "Choose a Box only you can reach, such as your personal jot, as your hub.");
    }
    let access = form.access.unwrap_or_default();
    let mut left = None;
    match T3Hub::first_where(T3Hub::user_id.eq(user.id)).await? {
        Some(mut hub) => {
            if hub.box_id != record.id {
                left = Some(hub.box_id);
            }
            update!(hub {
                box_id: record.id,
                auto_link: form.auto_link,
                access: access,
            })
            .await?;
        }
        None => {
            create!(T3Hub {
                user_id: user.id,
                box_id: record.id,
                auto_link: form.auto_link,
                access: access,
            })
            .await?;
        }
    }

    let mut status = format!("{} is your T3 hub.", record.machine);
    if let Some(old) = left {
        status = joined(status, leave(old, &user).await?);
    }

    Ok(Redirect::to("/t3-hub").with("status", status))
}

/// Clears the hub and unlinks the person's Boxes from it; a Launch links nothing from now on.
pub async fn destroy(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    let old = T3Hub::first_where(T3Hub::user_id.eq(user.id)).await?;
    T3Hub::query().filter(T3Hub::user_id.eq(user.id)).delete().await?;
    let mut status = "You have no T3 hub now.".to_owned();
    if let Some(old) = old {
        status = joined(status, leave(old.box_id, &user).await?);
    }

    Ok(Redirect::to("/t3-hub").with("status", status))
}

fn joined(status: String, note: String) -> String {
    if note.is_empty() {
        status
    } else {
        format!("{status} {note}")
    }
}

/// Unlinks the person's Boxes from the hub they left, when it runs, and says what happened.
async fn leave(old: u64, user: &User) -> laravel::Result<String> {
    let Some(old) = BoxRecord::find(old).await? else {
        return Ok(String::new());
    };
    let stay = format!(
        "Its links to your Boxes stay on {} until it runs and you unlink them, or it is deleted.",
        old.machine
    );
    let Ok(machines) = sc::machines().await else {
        return Ok(format!("Sandcastle did not answer. {stay}"));
    };
    if !machines
        .iter()
        .any(|machine| machine.name == old.machine && machine.state == MachineState::Running)
    {
        return Ok(format!("{} is not running. {stay}", old.machine));
    }
    let spokes = t3_hub::spokes_of(user.id, &old).await?;
    let spokes: Vec<&str> = spokes.iter().map(String::as_str).collect();

    Ok(match t3_hub::forget_links_to(&old, &spokes).await {
        Ok(0) => String::new(),
        Ok(count) => format!("Unlinked {count} of your Boxes from {}.", old.machine),
        Err(error) => format!("{error}. {stay}"),
    })
}
