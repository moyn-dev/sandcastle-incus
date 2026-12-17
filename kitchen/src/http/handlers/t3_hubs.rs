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

/// Chooses the hub, or changes how Boxes join it. Only one of the person's own Boxes may be it.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Valid(form): Valid<HubSettings>,
) -> laravel::Result<Redirect> {
    let Some(record) =
        BoxRecord::first_where(BoxRecord::machine.eq(&form.machine) & BoxRecord::user_id.eq(user.id)).await?
    else {
        invalid!(machine => "Choose one of your own Boxes as your hub.");
    };
    let access = form.access.unwrap_or_default();
    match T3Hub::first_where(T3Hub::user_id.eq(user.id)).await? {
        Some(mut hub) => {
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

    Ok(Redirect::to("/t3-hub").with("status", format!("{} is your T3 hub.", record.machine)))
}

/// Clears the hub. The links its T3 holds stay there; a Launch links nothing from now on.
pub async fn destroy(Authenticated(user): Authenticated<User>) -> laravel::Result<Redirect> {
    T3Hub::query().filter(T3Hub::user_id.eq(user.id)).delete().await?;

    Ok(Redirect::to("/t3-hub").with(
        "status",
        "You have no T3 hub now. Boxes it links to stay linked in its T3 until you unlink them there.",
    ))
}
