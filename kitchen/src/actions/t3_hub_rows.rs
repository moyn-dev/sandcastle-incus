//! What the Kitchen is doing to each row of `/t3-hub` (#447). Link, Relink, Unlink and Link all
//! answer at once and do their work in the server's background, a few seconds per Box, so no
//! request waits for a Box. Each row's attempt is kept in the cache by person and Box, and the
//! page polls while one is pending. Whether a Box is linked is still the hub's T3's own state
//! (`t3_hub::links`): an attempt only says what is under way, and why the last one did not link.

use futures_util::{StreamExt, stream};
use laravel::cache;
use laravel::prelude::*;
use laravel::task;
use serde::{Deserialize, Serialize};

use crate::actions::sc::{self, MachineState};
use crate::actions::t3_hub::{self, HubLink};
use crate::models::{BoxRecord, HubAccess};

/// What the Kitchen is doing, or last did, to one Box of a person's hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Attempt {
    Linking,
    Unlinking,
    Done {
        message: String,
    },
    /// Passed over: the Box is stopped or has no HTTPS address. Not a failure of the hub.
    Skipped {
        message: String,
    },
    Failed {
        message: String,
    },
}

impl Attempt {
    pub fn pending(&self) -> bool {
        matches!(self, Self::Linking | Self::Unlinking)
    }
}

/// The Boxes the last Link all took, to count its progress as their rows finish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub hub: String,
    pub machines: Vec<String>,
}

/// How long one Box's link may take: a pairing code, the link, and the two switches.
const LIMIT_MINUTES: i64 = 3;
/// How many Boxes Link all links at once.
const AT_ONCE: usize = 4;

fn key(user_id: u64, machine: &str) -> String {
    format!("t3-hub:attempt:{user_id}:{machine}")
}

fn batch_key(user_id: u64) -> String {
    format!("t3-hub:batch:{user_id}")
}

/// The attempt on each of `machines`, in their order. A pending one outlives its work by a
/// minute at most, so a server that stopped mid-link leaves no row pending for long.
pub async fn attempts(user_id: u64, machines: &[&str]) -> laravel::Result<Vec<Option<Attempt>>> {
    cache::many::<Attempt>(machines.iter().map(|machine| key(user_id, machine))).await
}

pub async fn batch(user_id: u64) -> laravel::Result<Option<Batch>> {
    cache::get::<Batch>(&batch_key(user_id)).await
}

async fn note(user_id: u64, machine: &str, attempt: &Attempt) -> laravel::Result<()> {
    let ttl = if attempt.pending() {
        (LIMIT_MINUTES + 1).minutes()
    } else {
        10.minutes()
    };
    cache::put(&key(user_id, machine), attempt, ttl).await?;
    Ok(())
}

/// Links `spoke` into `hub` in the background, and notes the outcome on its row.
pub async fn link(user_id: u64, hub: BoxRecord, spoke: BoxRecord, access: HubAccess) -> laravel::Result<()> {
    note(user_id, &spoke.machine, &Attempt::Linking).await?;
    task::background(async move {
        let outcome = linked(&hub, &spoke, access).await;
        note(user_id, &spoke.machine, &outcome).await
    })
}

async fn linked(hub: &BoxRecord, spoke: &BoxRecord, access: HubAccess) -> Attempt {
    match task::timeout(LIMIT_MINUTES.minutes(), t3_hub::link(hub, spoke, access)).await {
        Ok(Ok(Ok(_))) => Attempt::Done {
            message: format!("Linked into {}.", hub.machine),
        },
        Ok(Ok(Err(refusal))) if refusal.passes_over(&spoke.machine) => Attempt::Skipped {
            message: refusal.message(),
        },
        Ok(Ok(Err(refusal))) => Attempt::Failed {
            message: refusal.message(),
        },
        Ok(Err(error)) => Attempt::Failed {
            message: error.to_string(),
        },
        Err(_) => Attempt::Failed {
            message: format!("The link did not finish in {LIMIT_MINUTES} minutes. Try again."),
        },
    }
}

/// Ends `hub`'s link to `spoke` in the background, and notes the outcome on its row.
pub async fn unlink(user_id: u64, hub: BoxRecord, spoke: String) -> laravel::Result<()> {
    note(user_id, &spoke, &Attempt::Unlinking).await?;
    task::background(async move {
        let outcome = match task::timeout(LIMIT_MINUTES.minutes(), unlinked(&hub, &spoke)).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(error)) => Attempt::Failed {
                message: error.to_string(),
            },
            Err(_) => Attempt::Failed {
                message: format!("The unlink did not finish in {LIMIT_MINUTES} minutes. Try again."),
            },
        };
        note(user_id, &spoke, &outcome).await
    })
}

async fn unlinked(hub: &BoxRecord, spoke: &str) -> laravel::Result<Attempt> {
    let Ok(machines) = sc::machines().await else {
        return Ok(Attempt::Failed {
            message: "Sandcastle did not answer, so nothing was unlinked. Try again.".to_owned(),
        });
    };
    // `sc connect` starts a stopped Box: a hub that is not running is not asked.
    if !machines
        .iter()
        .any(|listed| listed.name == hub.machine && listed.state == MachineState::Running)
    {
        return Ok(Attempt::Failed {
            message: format!("{} is not running. Launch it again to start it.", hub.machine),
        });
    }
    let Some(origin) = machines
        .iter()
        .find(|listed| listed.name == spoke)
        .and_then(t3_hub::https_origin)
    else {
        return Ok(Attempt::Failed {
            message: format!("Sandcastle does not list {spoke} with an HTTPS address, so its link was not found."),
        });
    };

    Ok(match t3_hub::unlink(hub, &origin).await? {
        true => Attempt::Done {
            message: format!("Unlinked from {}.", hub.machine),
        },
        false => Attempt::Done {
            message: format!("{spoke} was not linked into {}.", hub.machine),
        },
    })
}

/// Link all: every one of `spokes` that runs, has an HTTPS address and is not linked, or whose
/// link is broken, is linked, `AT_ONCE` at a time, and each row fills in as its Box finishes. A
/// stopped Box is passed over with a line of its own. The hub's linked environments are turned
/// on once, before the Boxes are linked.
pub async fn link_all(user_id: u64, hub: BoxRecord, spokes: Vec<BoxRecord>, access: HubAccess) -> laravel::Result<()> {
    let machines: Vec<String> = spokes.iter().map(|spoke| spoke.machine.clone()).collect();
    for machine in &machines {
        note(user_id, machine, &Attempt::Linking).await?;
    }
    cache::put(
        &batch_key(user_id),
        &Batch {
            hub: hub.machine.clone(),
            machines,
        },
        10.minutes(),
    )
    .await?;

    task::background(async move {
        let Some(due) = due(user_id, &hub, &spokes).await? else {
            return Ok(());
        };
        stream::iter(due)
            .for_each_concurrent(AT_ONCE, |spoke| {
                let hub = &hub;
                async move {
                    let outcome = linked(hub, spoke, access).await;
                    if let Err(error) = note(user_id, &spoke.machine, &outcome).await {
                        tracing::warn!(r#box = %spoke.machine, %error, "a T3 hub link's outcome was not noted");
                    }
                }
            })
            .await;
        Ok(())
    })
}

/// The spokes Link all still has to link. Every other row gets its outcome here; `None` when the
/// whole batch ended here.
async fn due<'a>(
    user_id: u64,
    hub: &BoxRecord,
    spokes: &'a [BoxRecord],
) -> laravel::Result<Option<Vec<&'a BoxRecord>>> {
    let all_fail = async |message: String| -> laravel::Result<Option<Vec<&'a BoxRecord>>> {
        for spoke in spokes {
            note(
                user_id,
                &spoke.machine,
                &Attempt::Failed {
                    message: message.clone(),
                },
            )
            .await?;
        }
        Ok(None)
    };
    let Ok(machines) = sc::machines().await else {
        return all_fail("Sandcastle did not answer, so nothing was linked. Try again.".to_owned()).await;
    };
    if !machines
        .iter()
        .any(|machine| machine.name == hub.machine && machine.state == MachineState::Running)
    {
        return all_fail(format!("{} is not running. Launch it again to start it.", hub.machine)).await;
    }
    if let Err(why) = t3_hub::allow_links(hub).await? {
        return all_fail(
            t3_hub::LinkRefusal::LinksOff {
                machine: hub.machine.clone(),
                why,
            }
            .message(),
        )
        .await;
    }
    let links = match t3_hub::links(hub).await {
        Ok(links) => links,
        Err(error) => return all_fail(error.to_string()).await,
    };

    let mut due = Vec::new();
    for spoke in spokes {
        let listed = machines.iter().find(|machine| machine.name == spoke.machine);
        let skipped = match listed {
            None => Some(format!("Sandcastle does not list {}.", spoke.machine)),
            Some(machine) if machine.state != MachineState::Running => {
                Some(format!("{} is stopped, so it was passed over.", spoke.machine))
            }
            Some(machine) => match t3_hub::https_origin(machine) {
                None => Some(t3_hub::LinkRefusal::NoHttpsOrigin(spoke.machine.clone()).message()),
                Some(origin) => match t3_hub::state_of(&links, &origin) {
                    HubLink::NotLinked | HubLink::Broken { .. } => None,
                    HubLink::Linked { .. } | HubLink::Waiting { .. } => {
                        note(
                            user_id,
                            &spoke.machine,
                            &Attempt::Done {
                                message: format!("Already linked into {}.", hub.machine),
                            },
                        )
                        .await?;
                        continue;
                    }
                },
            },
        };
        match skipped {
            Some(message) => note(user_id, &spoke.machine, &Attempt::Skipped { message }).await?,
            None => due.push(spoke),
        }
    }

    Ok(Some(due))
}
