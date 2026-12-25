use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::task;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::actions::launch::LINK_KIND;
use crate::actions::sc::{self, Machine, MachineState};
use crate::actions::t3_hub::{self, PeerLink};
use crate::actions::t3_hub_rows::{self, Attempt};
use crate::models::{BoxRecord, HubAccess, T3Hub, User};

const READ_LIMIT: std::time::Duration = std::time::Duration::from_secs(12);

/// The T3 hub page (#445): which of the person's Boxes is their hub, how Boxes join it, and where
/// each of their Boxes stands in it. One `sc ls` and, when the hub runs, one read of its links.
/// Each row also carries what the Kitchen is doing to it (`t3_hub_rows`), which the page polls
/// while one is pending (#447).
pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Page> {
    let own = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(user.id) & BoxRecord::kind.ne(LINK_KIND))
        .order_by(BoxRecord::launched_at.desc())
        .get()
        .await?;
    let hub = t3_hub::hub_of(&user).await?;
    // The page polls while a row is pending, so each read has a share of the request's 30 seconds.
    let machines = task::timeout(READ_LIMIT, sc::machines())
        .await
        .ok()
        .and_then(Result::ok);
    let listed = |name: &str| machines.iter().flatten().find(|machine| machine.name == name);
    let running = |name: &str| listed(name).is_some_and(|machine| machine.state == MachineState::Running);

    let (links, links_error) = match &hub {
        Some((_, record)) if !t3_hub::may_be_hub(user.id, record) => (None, Some(t3_hub::not_private(&record.machine))),
        Some((_, record)) if running(&record.machine) => match task::timeout(READ_LIMIT, t3_hub::links(record)).await {
            Ok(Ok(links)) => (Some(links), None),
            Ok(Err(error)) => (None, Some(error.to_string())),
            Err(_) => (
                None,
                Some(format!("{} did not list its links in time. Try again.", record.machine)),
            ),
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

    let machines_shown: Vec<&str> = rows.iter().filter_map(|row| row["machine"].as_str()).collect();
    let attempts = t3_hub_rows::attempts(user.id, &machines_shown).await?;
    let progress = progress(t3_hub_rows::batch(user.id).await?, &machines_shown, &attempts);
    for (row, attempt) in rows.iter_mut().zip(attempts) {
        row["attempt"] = json!(attempt);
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
            progress => progress,
            links_error => links_error,
            sandcastle_error => machines.is_none().then_some("Sandcastle did not answer, so no Box's state is shown."),
        },
    ))
}

/// How far the last Link all got, counted from its rows' attempts.
fn progress(batch: Option<t3_hub_rows::Batch>, machines: &[&str], attempts: &[Option<Attempt>]) -> Option<Value> {
    let batch = batch?;
    let of_batch: Vec<&Attempt> = machines
        .iter()
        .zip(attempts)
        .filter(|(machine, _)| batch.machines.iter().any(|taken| taken == *machine))
        .filter_map(|(_, attempt)| attempt.as_ref())
        .collect();
    let count = |done: fn(&Attempt) -> bool| of_batch.iter().filter(|attempt| done(attempt)).count();
    Some(json!({
        "hub": batch.hub,
        "total": batch.machines.len(),
        "pending": count(Attempt::pending),
        "linked": count(|attempt| matches!(attempt, Attempt::Done { .. })),
        "skipped": count(|attempt| matches!(attempt, Attempt::Skipped { .. })),
        "failed": count(|attempt| matches!(attempt, Attempt::Failed { .. })),
    }))
}

fn label(record: &BoxRecord) -> String {
    let Ok(target) = record.target() else {
        return record.machine.clone();
    };
    match (target.repository(), target.number()) {
        (Some(repository), Some(number)) => format!("{repository} #{number}"),
        _ => target.to_string(),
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

/// Unlinks the person's Boxes from the hub they left, when it runs, in the background, and says
/// what happens. `sc ls` is the one call the request waits for.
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
    let machine = old.machine.clone();
    laravel::task::background(async move {
        let spokes: Vec<&str> = spokes.iter().map(String::as_str).collect();
        match t3_hub::forget_links_to(&old, &spokes).await {
            Ok(count) => {
                tracing::info!(hub = %old.machine, count, "unlinked a person's Boxes from the T3 hub they left")
            }
            Err(error) => {
                tracing::warn!(hub = %old.machine, %error, "could not unlink a person's Boxes from the T3 hub they left")
            }
        }
        Ok(())
    })?;

    Ok(format!("Your Boxes are being unlinked from {machine}."))
}
