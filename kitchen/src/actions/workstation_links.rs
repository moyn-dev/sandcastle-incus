//! What a Workstation's pairing codes became on a Box, and how the Kitchen ends it (ADR-0009,
//! decisions 10, 12 and 15). Each code leaves a `workstation_links` row with its T3 pairing id,
//! scopes and window, in the Box's own clock. The Kitchen finds the sessions a code became by
//! that window, never by a label, and revokes them itself: an offline or hostile Workstation
//! loses them whatever it does.
//!
//! Every function here that talks to a Box asks a fresh `sc ls` first, because `sc connect`
//! starts a stopped Box. The one exception is [`reconcile_started`], which a Launch or a start
//! calls right after it made the Box run.

use std::collections::BTreeSet;
use std::fmt;

use laravel::cache;
use laravel::model::{create, update};
use laravel::time::{Timestamp, ToSpan};
use serde::Deserialize;

use crate::actions::github::ResolvedRepository;
use crate::actions::launch::BoxName;
use crate::actions::membership::{self, Standing};
use crate::actions::sc::{self, Machine, MachineState};
use crate::actions::t3;
use crate::actions::workstations::{self, Access, Registered};
use crate::jobs::{Reconcile, ReconcileWorkstationLinks};
use crate::models::{BoxRecord, User, Workstation, WorkstationLink, WorkstationRule};

const STORE: &str = "database";

/// How long after a code's window the Kitchen reads what it became. The window is read in the
/// Box's clock; the margin covers the job's own delay.
pub const WINDOW_MARGIN_SECONDS: i64 = 30;

/// One reconcile or mint of a Box at a time. The lease covers the longest holder with margin: a
/// pairing reconciles a closed window first (two `workstation-links` runs, 60 s each), reads the
/// threads (15 s), turns links on (30 s), mints (60 s) and may revoke a wider code (60 s), 285 s
/// of `sc` timeouts in all.
const BOX_LOCK_SECONDS: i64 = 360;
const BOX_LOCK_WAIT_SECONDS: i64 = 60;

/// The person's rules and Workstations, read once to resolve any of their Boxes.
pub struct Owned {
    rules: Vec<workstations::Rule>,
    pub workstations: Vec<Workstation>,
}

impl Owned {
    pub async fn of(user_id: u64) -> laravel::Result<Self> {
        let rules = WorkstationRule::query()
            .filter(WorkstationRule::user_id.eq(user_id))
            .get()
            .await?
            .iter()
            .map(WorkstationRule::rule)
            .collect();
        let workstations = Workstation::query()
            .filter(Workstation::user_id.eq(user_id))
            .get()
            .await?;

        Ok(Self { rules, workstations })
    }

    /// The Workstation the Box belongs to now (decision 7), or `None` for Don't link.
    pub fn resolve(&self, record: &BoxRecord) -> Option<&Workstation> {
        let registered: Vec<Registered> = self.workstations.iter().map(Workstation::registered).collect();
        let id = workstations::resolve(&record.link_facts(), &self.rules, &registered)?;

        self.workstations
            .iter()
            .find(|workstation| workstation.workstation_id() == id)
    }

    /// The Workstation the person's rules give a repository that has no Box yet: what Automatic
    /// would choose, by GitHub's id and name for it.
    pub fn automatic(&self, user_id: u64, repository: &ResolvedRepository) -> Option<&Workstation> {
        let registered: Vec<Registered> = self.workstations.iter().map(Workstation::registered).collect();
        let named = repository.repository();
        let id = workstations::automatic(
            user_id,
            named.owner(),
            named.name(),
            Some(repository.id()),
            &self.rules,
            &registered,
        )?;

        self.workstations
            .iter()
            .find(|workstation| workstation.workstation_id() == id)
    }
}

/// Whether a Box runs, as a fresh `sc ls` lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    Running,
    Stopped,
    Gone,
}

impl Run {
    pub fn of(machines: &[Machine], name: &str) -> Self {
        match machines.iter().find(|machine| machine.name == name) {
            Some(machine) if machine.state == MachineState::Running => Self::Running,
            Some(_) => Self::Stopped,
            None => Self::Gone,
        }
    }
}

/// A pairing code. It prints as `[code]`, so no format string puts it in a log line or an error.
pub struct PairingCode(String);

impl PairingCode {
    /// The code itself, for the one place it goes: the pairing answer's body.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[code]")
    }
}

#[derive(Debug)]
pub struct Minted {
    pub pairing_id: String,
    pub scopes: Vec<String>,
    pub code: PairingCode,
    /// The pairing's window, in the Box's clock.
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

#[derive(Debug)]
pub enum Mint {
    Minted(Minted),
    /// The Box made a code with wider scopes than asked. It was revoked.
    Wider,
    /// The Box did not make one, or its answer could not be read. Nothing of it is kept.
    Failed,
}

/// Makes one pairing code on a running Box at the Workstation's access, with the Kitchen's own
/// script (`workstation_pairing.sh`) over `bash -s`: a Box keeps the `box.sh` of its last Launch.
pub async fn mint(name: &BoxName, workstation: &Workstation) -> laravel::Result<Mint> {
    let scopes: Vec<String> = workstation
        .access
        .scopes()
        .iter()
        .map(|scope| format!("--scope {scope}"))
        .collect();
    let script = format!(
        "label='Workstation {}'\nscopes=({})\n{}",
        workstation.workstation_id(),
        scopes.join(" "),
        include_str!("workstation_pairing.sh")
    );
    let result = sc::connect(name, "bash -s -- workstation-pairing")?
        .input(script)
        .timeout(60.seconds())
        .run()
        .await;
    let output = match result {
        Ok(result) if result.successful() => result.output().to_string(),
        Ok(result) => {
            tracing::warn!(r#box = %name, exit = ?result.exit_code(), "a Workstation's pairing code was not made");
            return Ok(Mint::Failed);
        }
        Err(error) => {
            tracing::warn!(r#box = %name, kind = %error_kind(&error), "a Workstation's pairing code was not made");
            return Ok(Mint::Failed);
        }
    };
    let Some(minted) = parse_minted(&output) else {
        tracing::warn!(r#box = %name, "the Box's answer to a Workstation's pairing code could not be read");
        return Ok(Mint::Failed);
    };
    if !within(&minted.scopes, workstation.access) {
        tracing::warn!(r#box = %name, workstation = workstation.id, "the Box made a pairing code with wider scopes than asked; it was revoked");
        on_box(name, &[minted.pairing_id.as_str()], &[]).await?;
        return Ok(Mint::Wider);
    }

    Ok(Mint::Minted(minted))
}

/// Keeps the row of a code just handed out.
pub async fn record(
    workstation: &Workstation,
    record: &BoxRecord,
    minted: &Minted,
) -> laravel::Result<WorkstationLink> {
    let link = create!(WorkstationLink {
        workstation_id: workstation.id,
        was_workstation: workstation.id,
        user_id: workstation.user_id,
        box_id: record.id,
        pairing_id: &minted.pairing_id,
        scopes: minted.scopes.join(" "),
        window_start: minted.created_at,
        window_end: minted.expires_at,
        created_at: laravel::now(),
    })
    .await?;

    Ok(link)
}

/// Queues the read of a code's window once it has closed. Call it after the Box's lock is
/// released: on the sync queue the job runs at once and takes that lock.
pub async fn read_window_later(link: &WorkstationLink) -> laravel::Result<()> {
    let delay = window_seconds(link) + WINDOW_MARGIN_SECONDS;
    crate::jobs::RecordWorkstationWindow { box_id: link.box_id }
        .dispatch()
        .delay(delay.seconds())
        .await?;

    Ok(())
}

/// Whether a link row's window is open: the Kitchen has not read what the code became yet.
pub fn is_open(link: &WorkstationLink) -> bool {
    link.recorded_at.is_none()
}

/// Seconds until a row's window has closed by the Kitchen's clock, with the margin; zero once it
/// has.
pub fn seconds_until_closed(link: &WorkstationLink) -> i64 {
    let closes = link.created_at.as_second() + window_seconds(link) + WINDOW_MARGIN_SECONDS;

    (closes - Timestamp::from(laravel::now()).as_second()).max(0)
}

/// Ends the stale links of one Box and records the windows that closed (decision 15). It asks a
/// fresh `sc ls`, and nothing talks to a Box that does not run.
pub async fn reconcile(record: &BoxRecord) -> laravel::Result<()> {
    if !has_links(record).await? {
        return Ok(());
    }
    let served = served(record.user_id).await?;
    let machines = sc::machines().await?;

    locked(record, Run::of(&machines, &record.machine), served).await
}

/// [`reconcile`] for a Box a Launch or a start has just made run, before anything else talks
/// to it. It asks no `sc ls`: the caller saw the Box answer.
pub async fn reconcile_started(record: &BoxRecord) -> laravel::Result<()> {
    // A Box without a link row asks nothing, GitHub included.
    if !has_links(record).await? {
        return Ok(());
    }
    let served = served(record.user_id).await?;

    locked(record, Run::Running, served).await
}

/// Reconciles each of the person's Boxes that has a link row, after a rule or a Workstation's
/// access changed.
pub async fn reconcile_person(user: &User) -> laravel::Result<()> {
    let records = BoxRecord::query().filter(BoxRecord::user_id.eq(user.id)).get().await?;
    let mut asked = None;
    for record in records {
        if !has_links(&record).await? {
            continue;
        }
        let (served, machines) = match &asked {
            Some(asked) => asked,
            None => asked.insert((served(user.id).await?, sc::machines().await?)),
        };
        let run = Run::of(machines, &record.machine);
        locked(&record, run, *served).await?;
    }

    Ok(())
}

/// Queues a reconcile (`ReconcileWorkstationLinks`), so no web request waits for a Box. A
/// dispatch that fails is logged: the sweep comes back to it. On the sync queue the reconcile runs
/// here, and its failure is logged the same way.
pub async fn reconcile_later(of: Reconcile) {
    let dispatched = ReconcileWorkstationLinks { of }.dispatch().await;
    if let Err(error) = dispatched {
        tracing::warn!(?of, %error, "Workstation links were not reconciled yet; the sweep tries again");
    }
}

/// Reconciles the Boxes that had a link row of a Workstation just removed. Its rows are stale
/// whatever the membership, so it asks none.
pub async fn reconcile_removed(workstation_id: u64) -> laravel::Result<()> {
    let box_ids: BTreeSet<u64> = WorkstationLink::query()
        .filter(WorkstationLink::was_workstation.eq(workstation_id))
        .get()
        .await?
        .iter()
        .map(|link| link.box_id)
        .collect();
    if box_ids.is_empty() {
        return Ok(());
    }
    let machines = sc::machines().await?;
    for box_id in box_ids {
        let Some(record) = BoxRecord::find(box_id).await? else {
            continue;
        };
        locked(&record, Run::of(&machines, &record.machine), true).await?;
    }

    Ok(())
}

/// Every 5 minutes: asks the membership of every person with a Workstation (`Left` cuts them
/// off, which removes their Workstations), then reconciles every Box with a link row.
pub async fn sweep() -> laravel::Result<()> {
    let owners: BTreeSet<u64> = Workstation::query()
        .get()
        .await?
        .iter()
        .map(|workstation| workstation.user_id)
        .collect();
    for user_id in owners {
        if let Some(user) = User::find(user_id).await?
            && let Err(error) = membership::standing(&user).await
        {
            tracing::warn!(user = user_id, %error, "a Workstation owner's membership could not be asked");
        }
    }

    let box_ids: BTreeSet<u64> = WorkstationLink::query()
        .get()
        .await?
        .iter()
        .map(|link| link.box_id)
        .collect();
    if box_ids.is_empty() {
        return Ok(());
    }
    let machines = sc::machines().await?;
    for box_id in box_ids {
        let Some(record) = BoxRecord::find(box_id).await? else {
            continue;
        };
        let reconciled = async {
            let served = served(record.user_id).await?;
            locked(&record, Run::of(&machines, &record.machine), served).await
        };
        if let Err(error) = reconciled.await {
            tracing::warn!(r#box = %record.machine, %error, "a Box's Workstation links were not reconciled");
        }
    }

    Ok(())
}

/// Runs `work` while holding the Box's lock, which a mint and a reconcile of one Box share.
/// `None` when another holds it longer than `wait`.
pub async fn holding<T, F, Fut>(record: &BoxRecord, wait: i64, work: F) -> laravel::Result<Option<T>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    let lock = cache::store(STORE)?.lock(&format!("workstation-box:{}", record.id), BOX_LOCK_SECONDS.seconds());
    let held = if wait == 0 {
        lock.get(work).await?
    } else {
        match lock.block(wait.seconds()).get(work).await {
            Ok(value) => Some(value),
            Err(error) if error.is::<cache::LockTimeout>() => None,
            Err(error) => return Err(error),
        }
    };

    Ok(held)
}

async fn locked(record: &BoxRecord, run: Run, served: bool) -> laravel::Result<()> {
    let done = holding(record, BOX_LOCK_WAIT_SECONDS, || reconcile_on(record, run, served)).await?;
    if done.is_none() {
        tracing::info!(r#box = %record.machine, "a Box's Workstation links were busy; the sweep comes back");
    }

    Ok(())
}

/// The reconcile itself, for a caller that holds the Box's lock. Stateless: it compares each row
/// with what the rows say now, so two changes before it runs end as one.
pub async fn reconcile_on(record: &BoxRecord, run: Run, served: bool) -> laravel::Result<()> {
    // The Box's choice as it is now, not as the caller read it.
    let Some(record) = BoxRecord::find(record.id).await? else {
        return Ok(());
    };
    let record = &record;
    let links = WorkstationLink::query()
        .filter(WorkstationLink::box_id.eq(record.id))
        .get()
        .await?;
    if links.is_empty() {
        return Ok(());
    }
    match run {
        Run::Gone => {
            WorkstationLink::query()
                .filter(WorkstationLink::box_id.eq(record.id))
                .delete()
                .await?;
            return Ok(());
        }
        Run::Stopped => return Ok(()),
        Run::Running => {}
    }

    let owned = Owned::of(record.user_id).await?;
    let current = owned.resolve(record);
    let is_stale = |link: &WorkstationLink| {
        !served
            || link.workstation_id.is_none()
            || current.map(|workstation| workstation.id) != link.workstation_id
            || current.is_none_or(|workstation| !within(&scopes_of(link), workstation.access))
    };
    let wants_box = links
        .iter()
        .any(|link| is_stale(link) || (is_open(link) && seconds_until_closed(link) == 0));
    if !wants_box {
        return Ok(());
    }

    let name = record.name()?;
    let Some(seen) = on_box(&name, &[], &[]).await? else {
        tracing::warn!(r#box = %record.machine, "the Box's T3 sessions could not be read; its Workstation links wait");
        return Ok(());
    };
    let mut links = links;
    for link in links
        .iter_mut()
        .filter(|link| is_open(link) && seen.now > link.window_end)
    {
        let found = seen.in_window(link);
        update!(link {
            session_ids: found.join(" "),
            recorded_at: laravel::now(),
        })
        .await?;
    }

    let stale: Vec<&WorkstationLink> = links.iter().filter(|link| is_stale(link)).collect();
    if stale.is_empty() {
        return Ok(());
    }
    let sessions_of = |link: &WorkstationLink| -> Vec<String> {
        match (&link.session_ids, link.recorded_at) {
            (Some(ids), Some(_)) => ids.split_whitespace().map(str::to_owned).collect(),
            _ => seen.in_window(link),
        }
    };
    let pairings: BTreeSet<&str> = stale
        .iter()
        .map(|link| link.pairing_id.as_str())
        .filter(|id| seen.pairings.iter().any(|listed| listed == id))
        .collect();
    let sessions: BTreeSet<String> = stale
        .iter()
        .flat_map(|link| sessions_of(link))
        .filter(|id| seen.sessions.iter().any(|session| &session.id == id))
        .collect();
    let after = if pairings.is_empty() && sessions.is_empty() {
        seen.clone()
    } else {
        let pairings: Vec<&str> = pairings.into_iter().collect();
        let sessions: Vec<&str> = sessions.iter().map(String::as_str).collect();
        match on_box(&name, &pairings, &sessions).await? {
            Some(after) => after,
            None => {
                tracing::warn!(r#box = %record.machine, "the Box did not answer the revocation; its Workstation links wait");
                return Ok(());
            }
        }
    };

    let mut ended = 0;
    for link in stale {
        let closed = after.now > link.window_end;
        let left = sessions_of(link)
            .iter()
            .any(|id| after.sessions.iter().any(|session| &session.id == id))
            || after.pairings.iter().any(|id| id == &link.pairing_id);
        if closed && !left {
            WorkstationLink::query()
                .filter(WorkstationLink::id.eq(link.id))
                .delete()
                .await?;
            ended += 1;
        }
    }
    tracing::info!(r#box = %record.machine, ended, "a Box's stale Workstation links were revoked");

    Ok(())
}

async fn has_links(record: &BoxRecord) -> laravel::Result<bool> {
    Ok(WorkstationLink::first_where(WorkstationLink::box_id.eq(record.id))
        .await?
        .is_some())
}

/// Whether the person is served (`membership::standing`). `Left` cuts them off first.
async fn served(user_id: u64) -> laravel::Result<bool> {
    let Some(user) = User::find(user_id).await? else {
        return Ok(false);
    };

    Ok(matches!(membership::standing(&user).await?, Standing::Served))
}

/// Whether `scopes` are a link's within the access: every one is one the access gives, and they
/// hold `orchestration:read`, which every access gives. An empty list is no link's.
pub fn within(scopes: &[String], access: Access) -> bool {
    scopes.iter().any(|scope| scope == "orchestration:read")
        && scopes.iter().all(|scope| access.scopes().contains(&scope.as_str()))
}

pub fn scopes_of(link: &WorkstationLink) -> Vec<String> {
    link.scopes.split_whitespace().map(str::to_owned).collect()
}

fn window_seconds(link: &WorkstationLink) -> i64 {
    (link.window_end.as_second() - link.window_start.as_second()).max(0)
}

/// A session on a Box as T3 lists it, raw.
#[derive(Clone, Debug)]
struct Session {
    id: String,
    issued_at: Timestamp,
    scopes: Vec<String>,
}

/// What a Box said: its clock, and T3's sessions and pairings.
#[derive(Clone, Debug)]
struct Seen {
    now: Timestamp,
    sessions: Vec<Session>,
    pairings: Vec<String>,
}

impl Seen {
    /// Every session issued in the row's window whose scopes are within the code's, whatever
    /// its subject or label (decision 12).
    fn in_window(&self, link: &WorkstationLink) -> Vec<String> {
        let scopes = scopes_of(link);
        self.sessions
            .iter()
            .filter(|session| link.window_start <= session.issued_at && session.issued_at <= link.window_end)
            .filter(|session| session.scopes.iter().all(|scope| scopes.contains(scope)))
            .map(|session| session.id.clone())
            .collect()
    }
}

/// Revokes the given pairings and sessions on a running Box, then reads its clock and T3's
/// lists. `None` when the Box did not answer.
async fn on_box(name: &BoxName, pairings: &[&str], sessions: &[&str]) -> laravel::Result<Option<Seen>> {
    let ids = |ids: &[&str]| -> String {
        ids.iter()
            .filter(|id| t3::valid_id(id))
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let script = format!(
        "revoke_pairings='{}'\nrevoke_sessions='{}'\n{}",
        ids(pairings),
        ids(sessions),
        include_str!("workstation_links.sh")
    );
    let result = sc::connect(name, "bash -s -- workstation-links")?
        .input(script)
        .timeout(60.seconds())
        .run()
        .await;

    Ok(match result {
        Ok(result) if result.successful() => parse_seen(&result.output()),
        _ => None,
    })
}

fn parse_seen(output: &str) -> Option<Seen> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Listed {
        session_id: String,
        issued_at: String,
        #[serde(default)]
        scopes: Vec<String>,
    }
    let line = |prefix| output.lines().find_map(|line| line.strip_prefix(prefix));
    let now = line("Now: ")?.trim().parse().ok()?;
    let listed: Vec<Listed> = serde_json::from_str(line("Sessions: ")?).ok()?;
    let pairings: Vec<String> = serde_json::from_str(line("Pairings: ")?).ok()?;
    let sessions = listed
        .into_iter()
        .filter_map(|session| {
            Some(Session {
                issued_at: session.issued_at.parse().ok()?,
                id: session.session_id,
                scopes: session.scopes,
            })
        })
        .collect();

    Some(Seen {
        now,
        sessions,
        pairings,
    })
}

fn parse_minted(output: &str) -> Option<Minted> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Created {
        id: String,
        scopes: Vec<String>,
        credential: String,
        created_at: String,
        expires_at: String,
    }
    let created: Created = output.lines().rev().find_map(|line| serde_json::from_str(line).ok())?;
    if !t3::valid_id(&created.id) || created.credential.is_empty() {
        return None;
    }

    Some(Minted {
        pairing_id: created.id,
        scopes: created.scopes,
        code: PairingCode(created.credential),
        created_at: created.created_at.parse().ok()?,
        expires_at: created.expires_at.parse().ok()?,
    })
}

/// What kind of error a run of `sc` ended in, without its text: a process error can carry the
/// command's output.
fn error_kind(error: &laravel::Error) -> &'static str {
    if error.is::<laravel::process::ProcessTimedOut>() {
        "timed out"
    } else {
        "did not run"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minted_code_is_read_and_never_printed() {
        let output = r#"{"id":"69d130a0-f493","scopes":["orchestration:read"],"credential":"A578EJA94DLF","createdAt":"2026-12-25T10:58:26.148Z","expiresAt":"2026-12-25T11:00:26.148Z"}"#;
        let minted = parse_minted(output).expect("read");
        assert_eq!(minted.pairing_id, "69d130a0-f493");
        assert_eq!(minted.code.reveal(), "A578EJA94DLF");
        assert!(!format!("{minted:?}").contains("A578EJA94DLF"));
        assert!(parse_minted(r#"{"id":"x y","scopes":[],"credential":"c","createdAt":"2026-12-25T10:58:26Z","expiresAt":"2026-12-25T11:00:26Z"}"#).is_none());
    }

    #[test]
    fn scopes_are_within_an_access_only_when_it_gives_each() {
        let read = vec!["orchestration:read".to_owned()];
        let operate = vec!["orchestration:read".to_owned(), "orchestration:operate".to_owned()];
        assert!(within(&read, Access::ReadOnly));
        assert!(within(&read, Access::Auto));
        assert!(!within(&operate, Access::ReadOnly));
        assert!(within(&operate, Access::ApprovalRequired));
        assert!(!within(&["terminal:operate".to_owned()], Access::FullAccess));
        assert!(!within(&[], Access::FullAccess), "an empty list is refused");
        assert!(
            !within(&["orchestration:operate".to_owned()], Access::Auto),
            "a list without orchestration:read is refused"
        );
    }
}
