//! What a Workstation may ask of the Kitchen with its key (ADR-0009, decisions 9-11): its own
//! list, a pairing code for a Box on it, and a report of what it did. A Box that is not on the
//! list at this moment, does not exist, or is another person's is the same answer.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use laravel::model::update;
use laravel::time::{Timestamp, ToSpan};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::actions::boxes;
use crate::actions::sc::{self, MachineState};
use crate::actions::t3::{self, ThreadState};
use crate::actions::workstation_links::{self, Mint, Owned, PairingCode, Run};
use crate::models::{BoxId, BoxRecord, Workstation, WorkstationLink};

/// How many `sc` calls `/api/workstation` may run at once, across the Kitchen.
const SC_CALLS: usize = 4;
static SC_PERMITS: Semaphore = Semaphore::const_new(SC_CALLS);

/// How many lists one Workstation may hold open at once.
pub const OPEN_LISTS: usize = 2;
static OPEN: LazyLock<Mutex<HashMap<u64, usize>>> = LazyLock::new(Mutex::default);

/// A link this close to its end renews even while a thread runs.
const RENEW_ANYWAY_HOURS: i64 = 24;

/// What T3 gives a link session, when no report said otherwise.
const LINK_DAYS: i64 = 30;

/// How long a Workstation waits after `busy` or a full limit.
pub const RETRY_SECONDS: i64 = 300;
pub const BUSY_LIMIT_RETRY_SECONDS: i64 = 5;

/// Longest message a report keeps.
pub const MESSAGE_CHARS: usize = 300;

/// The Workstation's list (decision 9), from the stored rows and the kept listing. No `sc`.
pub async fn list(workstation: &Workstation) -> laravel::Result<Value> {
    let owned = Owned::of(workstation.user_id).await?;
    let records = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(workstation.user_id))
        .get()
        .await?;
    let kept = sc::kept().await?;
    let machines = kept.machines.unwrap_or_default();

    let mut listed = Vec::new();
    for record in records
        .iter()
        .filter(|record| owned.resolve(record).map(|own| own.id) == Some(workstation.id))
    {
        let machine = machines.iter().find(|machine| machine.name == record.machine);
        let link_until = latest_link(workstation, record).await?.and_then(|link| link.link_until);
        listed.push(Listed {
            r#box: record.box_id(),
            name: record.machine.clone(),
            url: machine.and_then(https_origin),
            running: machine.is_some_and(|machine| machine.state == MachineState::Running),
            link_until,
        });
    }
    listed.sort_by_key(|listed| listed.r#box.0);

    let mut answer = json!({
        "workstation": { "id": workstation.workstation_id(), "name": workstation.name },
        "access": workstation.access,
        "boxes": listed,
    });
    let version: String = Sha256::digest(answer.to_string())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    answer["version"] = version.into();

    Ok(answer)
}

#[derive(Serialize)]
struct Listed {
    #[serde(rename = "box")]
    r#box: BoxId,
    name: String,
    url: Option<String>,
    running: bool,
    link_until: Option<Timestamp>,
}

/// A held list request of one Workstation. Dropping it gives the place back.
pub struct OpenList(u64);

impl OpenList {
    /// `None` when the Workstation holds [`OPEN_LISTS`] already.
    pub fn take(workstation: &Workstation) -> Option<Self> {
        let mut open = OPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let held = open.entry(workstation.id).or_default();
        if *held >= OPEN_LISTS {
            return None;
        }
        *held += 1;

        Some(Self(workstation.id))
    }
}

impl Drop for OpenList {
    fn drop(&mut self) {
        let mut open = OPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(held) = open.get_mut(&self.0) {
            *held = held.saturating_sub(1);
            if *held == 0 {
                open.remove(&self.0);
            }
        }
    }
}

/// The Box a word names when it is on the Workstation's list at this moment.
pub async fn on_list(workstation: &Workstation, word: &str) -> laravel::Result<Option<BoxRecord>> {
    let Ok(id) = word.parse::<BoxId>() else {
        return Ok(None);
    };
    let Some(record) = BoxRecord::find(id.0).await? else {
        return Ok(None);
    };
    if record.user_id != workstation.user_id {
        return Ok(None);
    }
    let owned = Owned::of(workstation.user_id).await?;
    let own = owned.resolve(&record).map(|own| own.id) == Some(workstation.id);

    Ok(own.then_some(record))
}

pub struct Paired {
    pub url: String,
    pub code: PairingCode,
    pub expires_at: Timestamp,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    NotOnList,
    NotRunning,
    Busy,
    WindowOpen {
        retry_after: i64,
    },
    RelaunchNeeded,
    LinksOff,
    /// Every `sc` place of `/api/workstation` is taken.
    Full,
    /// Sandcastle did not list the Machines.
    Unanswered,
    /// The Box did not make a code.
    Failed,
}

/// A pairing code for a Box on the list (decision 10).
pub async fn pair(workstation: &Workstation, word: &str, renew: bool) -> laravel::Result<Result<Paired, Refusal>> {
    let Some(record) = on_list(workstation, word).await? else {
        return Ok(Err(Refusal::NotOnList));
    };
    let Ok(_permit) = SC_PERMITS.try_acquire() else {
        return Ok(Err(Refusal::Full));
    };
    let machines = match sc::machines().await {
        Ok(machines) => machines,
        Err(error) => {
            tracing::warn!(r#box = %record.machine, %error, "Sandcastle did not list the Machines for a Workstation's pairing code");
            return Ok(Err(Refusal::Unanswered));
        }
    };
    let Some(url) = machines
        .iter()
        .find(|machine| machine.name == record.machine && machine.state == MachineState::Running)
        .and_then(https_origin)
    else {
        return Ok(Err(Refusal::NotRunning));
    };

    // The mint and its row run to their end as a task of their own: a Workstation that hangs up, or
    // the request's timeout, must never drop a minted code before its row is written, since only the
    // row lets the reconcile revoke what the code becomes (decisions 12 and 15).
    let (owned_workstation, owned_record) = (workstation.clone(), record.clone());
    let held = laravel::task::spawn(async move {
        let held = workstation_links::holding(&owned_record, 0, || async {
            mint_for(&owned_workstation, &owned_record, renew).await
        })
        .await?;
        if let Some(Ok((_, _, link))) = &held {
            workstation_links::read_window_later(link).await?;
        }
        Ok::<_, laravel::Error>(held)
    })
    .await
    .unwrap_or_else(|failed| std::panic::resume_unwind(failed.into_panic()))?;
    let Some(minted) = held else {
        return Ok(Err(Refusal::WindowOpen {
            retry_after: BUSY_LIMIT_RETRY_SECONDS,
        }));
    };

    let (code, expires_at, _link) = match minted {
        Ok(minted) => minted,
        Err(refusal) => return Ok(Err(refusal)),
    };
    Ok(Ok(Paired { url, code, expires_at }))
}

/// The part of a pairing that holds the Box's lock: no window may open beside another.
async fn mint_for(
    workstation: &Workstation,
    record: &BoxRecord,
    renew: bool,
) -> laravel::Result<Result<(PairingCode, Timestamp, WorkstationLink), Refusal>> {
    if open_links(record)
        .await?
        .iter()
        .any(|link| workstation_links::seconds_until_closed(link) == 0)
    {
        // The person is served: the guard asked a moment ago.
        workstation_links::reconcile_on(record, Run::Running, true).await?;
    }
    if let Some(retry_after) = open_links(record)
        .await?
        .iter()
        .map(workstation_links::seconds_until_closed)
        .max()
    {
        return Ok(Err(Refusal::WindowOpen {
            retry_after: retry_after.max(BUSY_LIMIT_RETRY_SECONDS),
        }));
    }

    let previous = latest_link(workstation, record).await?;
    let mut note = None;
    // Without a row of this Workstation on the Box, no session of it remains for a renewal to
    // take away: a lowered access has already revoked the wider one.
    let keeps_or_raises = previous
        .as_ref()
        .is_some_and(|link| workstation_links::within(&workstation_links::scopes_of(link), workstation.access));
    if renew && keeps_or_raises && threads_run(record).await? {
        let now = Timestamp::from(laravel::now());
        let ends = previous
            .as_ref()
            .and_then(|link| link.link_until.or(Some(link.window_start + (LINK_DAYS * 24).hours())));
        if ends.is_none_or(|ends| now + RENEW_ANYWAY_HOURS.hours() < ends) {
            return Ok(Err(Refusal::Busy));
        }
        note =
            Some("Renewed while a thread ran: the link had less than 24 hours left, and the thread lost its control.");
    }

    let name = record.name()?;
    let allowed = sc::allow_linked_environments(&name)?.run().await;
    if !allowed.is_ok_and(|result| result.successful() && matches!(result.output().trim(), "already" | "on")) {
        return Ok(Err(Refusal::LinksOff));
    }

    let minted = match workstation_links::mint(&name, workstation).await? {
        Mint::Minted(minted) => minted,
        Mint::Wider => return Ok(Err(Refusal::RelaunchNeeded)),
        Mint::Failed => return Ok(Err(Refusal::Failed)),
    };
    let mut link = workstation_links::record(workstation, record, &minted).await?;
    if let Some(note) = note {
        update!(link { last_message: note }).await?;
    }

    Ok(Ok((minted.code, minted.expires_at, link)))
}

/// Whether a thread runs on the Box, or its threads cannot be read: a renewal would take their
/// control away (decision 10).
async fn threads_run(record: &BoxRecord) -> laravel::Result<bool> {
    Ok(match t3::fetch(&record.machine, false).await? {
        Some(state) => state.threads.iter().any(|thread| thread.state != ThreadState::Settled),
        None => true,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reported {
    Stored,
    NotOnList,
    Invalid(&'static str, &'static str),
}

/// Stores what the service did for a Box on the list, on the Box's newest link row of this
/// Workstation (decision 11). For display only: no revocation depends on it. An `unlinked` report
/// is also taken for a Box that left the list and still has a row of this Workstation, which is
/// when the service unlinks it. `link_until` is kept between now and the row's window start
/// plus T3's 30 days.
pub async fn report(
    workstation: &Workstation,
    word: &str,
    result: &str,
    link_until: Option<&str>,
    message: Option<&str>,
) -> laravel::Result<Reported> {
    if !matches!(result, "linked" | "unlinked" | "failed") {
        return Ok(Reported::Invalid("result", "Give result linked, unlinked or failed."));
    }
    let link_until = match link_until {
        None => None,
        Some(at) => match at.parse::<Timestamp>() {
            Ok(at) => Some(at),
            Err(_) => return Ok(Reported::Invalid("link_until", "Give link_until as an RFC 3339 time.")),
        },
    };
    let record = match on_list(workstation, word).await? {
        Some(record) => record,
        None if result == "unlinked" => match left_list(workstation, word).await? {
            Some(record) => record,
            None => return Ok(Reported::NotOnList),
        },
        None => return Ok(Reported::NotOnList),
    };
    let message: Option<String> = message.map(|message| {
        message
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .take(MESSAGE_CHARS)
            .collect()
    });

    if let Some(mut link) = latest_link(workstation, &record).await? {
        let link_until = link_until.map(|at| bounded(at, link.window_start));
        update!(link {
            link_until: link_until,
            last_result: result,
            last_message: message,
            reported_at: laravel::now(),
        })
        .await?;
    }

    Ok(Reported::Stored)
}

/// A reported link end, no later than T3's 30 days from the window and no earlier than now.
fn bounded(at: Timestamp, window_start: Timestamp) -> Timestamp {
    let now = Timestamp::from(laravel::now());
    at.min(window_start + (LINK_DAYS * 24).hours()).max(now)
}

/// The Box a word names when it is not on the list but has a link row of this Workstation.
async fn left_list(workstation: &Workstation, word: &str) -> laravel::Result<Option<BoxRecord>> {
    let Ok(id) = word.parse::<BoxId>() else {
        return Ok(None);
    };
    let Some(record) = BoxRecord::find(id.0).await? else {
        return Ok(None);
    };
    if record.user_id != workstation.user_id {
        return Ok(None);
    }

    Ok(latest_link(workstation, &record).await?.map(|_| record))
}

async fn latest_link(workstation: &Workstation, record: &BoxRecord) -> laravel::Result<Option<WorkstationLink>> {
    WorkstationLink::query()
        .filter(WorkstationLink::box_id.eq(record.id) & WorkstationLink::workstation_id.eq(workstation.id))
        .order_by(WorkstationLink::id.desc())
        .first()
        .await
}

async fn open_links(record: &BoxRecord) -> laravel::Result<Vec<WorkstationLink>> {
    WorkstationLink::query()
        .filter(WorkstationLink::box_id.eq(record.id) & WorkstationLink::recorded_at.is_null())
        .get()
        .await
}

fn https_origin(machine: &sc::Machine) -> Option<String> {
    boxes::t3_origin(machine).filter(|origin| origin.starts_with("https://"))
}
