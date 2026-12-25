//! The warnings of a person's own Boxes (#551): looping and stalled threads, threads with a large
//! context and pull requests whose checks fail. Each occurrence is a stored [`Warning`] row, and
//! [`write`], the background tick `warnings`, is the only code that opens, keeps or closes one,
//! from what the background cached (the `t3-attention` tick, the activity sampler, the capture
//! index and the pull request status). Pages read the rows: no page, prop or poll reaches a Box
//! or asks GitHub, and a dismissal is a column of the occurrence it covers.
//!
//! The rules of the tick, with one `now` for each run:
//!
//! - A condition the caches show now is present. Presence is an observation: the caches name
//!   only threads that count now (`dashboard::reading`) and the last status GitHub gave each Box.
//! - A present condition with no open row opens one. One whose known marker differs from the
//!   row's known marker closes that row and opens another. A marker that is not known never splits,
//!   and the first known one fills it. A thread's row never takes the marker of the closed row
//!   before it: a cache that still names that one says nothing of the new occurrence.
//! - A pull request opens only from a status checked after its last row closed, so an older
//!   status of another Box cannot bring a failure back that a newer one saw end.
//! - An open row whose condition is absent closes only when its Box was observed: T3 answered
//!   lately (and, for looping and stalled, the activity sample is fresh). A Box that does not
//!   answer, is stopped or is unknown changes nothing. A pull request's row closes only when the
//!   freshest status that lists it says its checks do not fail or it is merged or closed, or when
//!   no Box of its repository is left ([`PullsSeen::observes`]). A status lists ten pull requests
//!   at most, so one that lists it not is no observation: the row is not seen and leaves the count.
//!   The statuses are the ones the Box cards ask for with the person's own token
//!   (`pull_status::of`), so a pull request's warning is as fresh as the last card poll.
//! - A row not seen for [`SHOWN_FOR`] is neither counted nor listed, without being closed: a Box
//!   that answers again brings it back with its dismissal.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use laravel::db::{self, values};
use laravel::model::update;
use laravel::time::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::actions::agent_sessions::context::Context;
use crate::actions::box_list::{self, View};
use crate::actions::dashboard;
use crate::actions::health::Health;
use crate::actions::live::Live;
use crate::actions::pull_status::{self, Checks, PullState, PullStatus};
use crate::actions::visibility::{self, Viewer};
use crate::models::{BoxId, BoxRecord, User, Warning, WarningKind};

/// A row the tick has not seen for this long is not counted or listed: its Box stopped
/// answering, or no status lists its pull request failing any more.
pub const SHOWN_FOR: SignedDuration = SignedDuration::from_mins(2);

/// How old the launcher's last allow of a Box's repository may be for the Box's failing pull
/// requests to count (ADR-0007). The `pull-refresh` tick asks a running Box's repository with
/// their token about every 2 minutes, so this outlasts its queue.
pub const ALLOWED_FOR: SignedDuration = SignedDuration::from_mins(10);

/// What the Warnings page shows of one occurrence: the row, with what the caches say of it now.
/// Every detail is `None` when the caches no longer say it, and the row is listed all the same,
/// so the page lists exactly what the count counts.
#[derive(Debug, Serialize)]
pub struct Listed {
    /// The occurrence's row: what Dismiss sends.
    pub id: u64,
    pub kind: WarningKind,
    /// The Box: a thread's own, a pull request's the one whose status is freshest.
    pub box_id: Option<BoxId>,
    pub machine: Option<String>,
    /// The thread's title, redacted; `None` for a pull request.
    pub thread_title: Option<String>,
    pub agent: Option<String>,
    /// A session run without T3.
    pub direct: bool,
    /// A looping or stalled thread's live status, which says why.
    pub live: Option<Live>,
    /// A large context's numbers.
    pub context: Option<Context>,
    pub pull: Option<Pull>,
    /// Since when: the health's, the context's `as_of`, the pull request's last update.
    pub since: Option<Timestamp>,
    /// Whether the person may open the Box's T3 and its terminal.
    pub can_reach: bool,
}

#[derive(Debug, Serialize)]
pub struct Pull {
    pub number: u64,
    pub url: String,
    pub title: String,
}

/// What the Warnings page shows: the warnings counted, and how many more are dismissed.
#[derive(Debug, Serialize)]
pub struct Shown {
    pub warnings: Vec<Listed>,
    pub dismissed: u64,
}

/// Which of the person's warnings to dismiss.
pub enum Dismiss {
    /// One open occurrence of the person's, by its row.
    One(u64),
    /// Every warning the person's count counts now.
    All,
}

/// The person's open warnings seen lately.
fn shown_query(user: &User, now: Timestamp) -> db::Builder<Warning> {
    Warning::query()
        .filter(Warning::user_id.eq(user.id) & Warning::closed_at.is_null() & Warning::last_seen_at.ge(now - SHOWN_FOR))
}

/// The number of warnings not dismissed, for the navigation. GitHub is not asked.
pub async fn count(user: &User) -> laravel::Result<u64> {
    let now = Timestamp::from(laravel::now());
    let rows = shown_query(user, now)
        .filter(Warning::dismissed_at.is_null())
        .get()
        .await?;

    Ok(Allowed::of(user.id, &rows, now).await?.shown(rows).len() as u64)
}

/// The failing pull requests the person may see now (ADR-0007): those that a status of a Box of
/// theirs lists, whose repository, as the Box stores it, GitHub allowed them by a live ask with
/// their token within [`ALLOWED_FOR`]. Nothing stored, a refusal or an older allow hides a Box's.
/// Rows and dismissals stay as they are: a hidden warning shows again, dismissed or not, once an
/// allow does.
struct Allowed {
    /// The Boxes whose statuses may say how a pull request stands.
    boxes: HashSet<u64>,
    /// The failing pull request rows among those given that no such status lists.
    hidden: HashSet<u64>,
}

impl Allowed {
    /// Reads nothing when no row is a failing pull request.
    async fn of(user_id: u64, rows: &[Warning], now: Timestamp) -> laravel::Result<Self> {
        let mut allowed = Self {
            boxes: HashSet::new(),
            hidden: HashSet::new(),
        };
        if !rows.iter().any(|row| row.kind == WarningKind::FailingPull) {
            return Ok(allowed);
        }
        let mut listed = HashSet::new();
        for record in BoxRecord::query().filter(BoxRecord::user_id.eq(user_id)).get().await? {
            // A Box for a link has no repository, so no pull request of its can fail.
            let Some(repository) = record.target().ok().and_then(|target| target.repository().cloned()) else {
                continue;
            };
            if !visibility::allowed_since(user_id, &repository, now - ALLOWED_FOR).await? {
                continue;
            }
            if let Some(status) = pull_status::cached(&record).await? {
                listed.extend(status.pulls.iter().map(|pull| pull.url.to_ascii_lowercase()));
            }
            allowed.boxes.insert(record.id);
        }
        allowed.hidden = rows
            .iter()
            .filter(|row| row.kind == WarningKind::FailingPull && !listed.contains(&row.subject))
            .map(|row| row.id)
            .collect();

        Ok(allowed)
    }

    /// The rows the person may see.
    fn shown(&self, rows: Vec<Warning>) -> Vec<Warning> {
        rows.into_iter().filter(|row| !self.hidden.contains(&row.id)).collect()
    }
}

/// The warnings the count counts, each with what the caches say of it now, and the number
/// dismissed. The details come through the Dashboard's paths: the threads of the person's own
/// Boxes (`box_list::seen` with `View::Mine`, `dashboard::reading`) and the statuses of those
/// Boxes, so visibility and redaction are the Dashboard's.
pub async fn shown(viewer: &mut Viewer<'_>) -> laravel::Result<Shown> {
    let now = Timestamp::from(laravel::now());
    let rows = shown_query(viewer.user, now).get().await?;
    let allowed = Allowed::of(viewer.user.id, &rows, now).await?;
    let (dismissed, rows): (Vec<Warning>, Vec<Warning>) = allowed
        .shown(rows)
        .into_iter()
        .partition(|row| row.dismissed_at.is_some());
    let seen = box_list::seen(viewer, View::Mine).await?;

    let mut threads: HashMap<u64, Vec<dashboard::DashboardThread>> = HashMap::new();
    for (record, _) in &seen {
        if rows.iter().any(|row| row.box_id == Some(record.id))
            && let Some(reading) = dashboard::reading(record, now).await?
        {
            threads.insert(record.id, reading.threads);
        }
    }
    let mut pulls: BTreeMap<String, (Timestamp, PullStatus, &BoxRecord, bool)> = BTreeMap::new();
    if rows.iter().any(|row| row.kind == WarningKind::FailingPull) {
        for (record, access) in seen.iter().filter(|(record, _)| allowed.boxes.contains(&record.id)) {
            let Some(status) = pull_status::cached(record).await? else {
                continue;
            };
            let Some(checked_at) = status.checked_at else {
                continue;
            };
            for pull in status.pulls {
                let url = pull.url.to_ascii_lowercase();
                if pulls.get(&url).is_none_or(|(at, ..)| *at < checked_at) {
                    pulls.insert(url, (checked_at, pull, record, access.can_reach()));
                }
            }
        }
    }

    let mut warnings = Vec::new();
    for row in rows {
        let mut listed = Listed {
            id: row.id,
            kind: row.kind,
            box_id: None,
            machine: None,
            thread_title: None,
            agent: None,
            direct: false,
            live: None,
            context: None,
            pull: None,
            since: None,
            can_reach: false,
        };
        if row.kind == WarningKind::FailingPull {
            if let Some((_, pull, record, can_reach)) = pulls.get(&row.subject) {
                listed.box_id = Some(record.box_id());
                listed.machine = Some(record.machine.clone());
                listed.can_reach = *can_reach;
                listed.since = pull.updated_at.parse().ok();
                listed.pull = Some(Pull {
                    number: pull.number,
                    url: pull.url.clone(),
                    title: pull.title.clone(),
                });
            }
        } else if let Some((record, access)) = seen.iter().find(|(record, _)| Some(record.id) == row.box_id) {
            listed.box_id = Some(record.box_id());
            listed.machine = Some(record.machine.clone());
            listed.can_reach = access.can_reach();
            let thread = threads
                .get(&record.id)
                .into_iter()
                .flatten()
                .find(|thread| subject_of(row.kind, thread).is_some_and(|(subject, _)| subject == row.subject));
            if let Some(thread) = thread {
                listed.thread_title = Some(thread.title.clone());
                listed.agent = thread.detail.as_ref().and_then(|detail| detail.agent.clone());
                listed.direct = thread.direct;
                if row.kind == WarningKind::LargeContext {
                    listed.since = thread.context.as_ref().map(|context| context.as_of);
                    listed.context = thread.context.clone();
                } else {
                    listed.since = thread.live.health.as_ref().and_then(Health::since);
                    listed.live = Some(thread.live.clone());
                }
            }
        }
        warnings.push(listed);
    }
    warnings.sort_by_key(|warning| {
        let tokens = warning.context.as_ref().map_or(0, |context| context.context_tokens);
        (
            warning.kind,
            Reverse(tokens),
            warning.since.is_none(),
            warning.since,
            warning.id,
        )
    });

    Ok(Shown {
        warnings,
        dismissed: dismissed.len() as u64,
    })
}

/// Dismisses one of the person's open warnings, or all those counted now. Another person's row,
/// or a closed one, is a `404`. Each runs in one transaction, so what it judged visible is what it
/// writes: neither the writer nor another action changes the rows in between (ADR-0007).
pub async fn dismiss(user: &User, which: Dismiss) -> laravel::Result<()> {
    let now = Timestamp::from(laravel::now());
    db::transaction(async |_tx| match which {
        Dismiss::One(id) => {
            write_first(user).await?;
            let rows = Warning::query()
                .filter(Warning::id.eq(id) & Warning::user_id.eq(user.id) & Warning::closed_at.is_null())
                .get()
                .await?;
            // A row the person may not see now is one they cannot dismiss, as "Dismiss all" skips it.
            if Allowed::of(user.id, &rows, now).await?.shown(rows).is_empty() {
                return Err(laravel::abort(404));
            }
            update!(Warning::query().filter(Warning::id.eq(id)) {
                dismissed_at: Some(now),
            })
            .await?;
            Ok(())
        }
        Dismiss::All => {
            write_first(user).await?;
            // Only what the count counts: a hidden pull request's row keeps its dismissal as it is.
            let touched = || shown_query(user, now).filter(Warning::dismissed_at.is_null());
            let hidden = hidden_among(touched(), user, now).await?;
            update!(touched().filter(Warning::id.is_not_in(hidden)) {
                dismissed_at: Some(now),
            })
            .await?;
            Ok(())
        }
    })
    .await
}

/// Shows the person's dismissed warnings again: those still open that they may see now. A hidden
/// pull request's row keeps its dismissal, as "Dismiss all" leaves it undismissed (ADR-0007). It
/// runs in one transaction, as `dismiss` does.
pub async fn restore(user: &User) -> laravel::Result<()> {
    let now = Timestamp::from(laravel::now());
    db::transaction(async |_tx| {
        write_first(user).await?;
        let touched = || {
            Warning::query().filter(
                Warning::user_id.eq(user.id) & Warning::closed_at.is_null() & Warning::dismissed_at.is_not_null(),
            )
        };
        let hidden = hidden_among(touched(), user, now).await?;
        update!(touched().filter(Warning::id.is_not_in(hidden)) {
            dismissed_at: None::<Timestamp>,
        })
        .await?;
        Ok(())
    })
    .await
}

/// Starts an action's transaction with a write to the person's rows, so SQLite takes its write lock
/// first and waits out the busy timeout for it once, as main's one `UPDATE` does. A transaction that
/// read first fails at once when it upgrades to write beside another writer (#336). Holding the lock
/// from the start, the transaction never reads a stale snapshot, so it is tried once.
async fn write_first(user: &User) -> laravel::Result<()> {
    let id = user.id;
    db::query!("UPDATE warnings SET user_id = user_id WHERE user_id = {id}")
        .update()
        .await?;
    Ok(())
}

/// Which of the rows `touched` selects the person may not see now (ADR-0007): the rows an action
/// leaves as they are. Judged among the rows the action's update selects alone, so the list stays
/// as short as those rows.
async fn hidden_among(touched: db::Builder<Warning>, user: &User, now: Timestamp) -> laravel::Result<Vec<u64>> {
    let rows = touched.get().await?;
    Ok(Allowed::of(user.id, &rows, now).await?.hidden.into_iter().collect())
}

/// The background tick `warnings`.
pub async fn tick() -> laravel::Result<()> {
    write(Timestamp::from(laravel::now())).await
}

/// One run of the writer, every freshness judged by `now`: each Box's caches are read once, and
/// what that read observed decides which rows it may close.
pub async fn write(now: Timestamp) -> laravel::Result<()> {
    let open = Warning::query().filter(Warning::closed_at.is_null()).get().await?;
    let records = BoxRecord::query().get().await?;

    for record in &records {
        let mut seen = observe(record, now).await?;
        let contexts: Vec<String> = seen
            .present
            .iter()
            .filter(|present| present.kind == WarningKind::LargeContext && present.marker.is_some())
            .map(|present| present.subject.clone())
            .collect();
        if !contexts.is_empty() {
            let closed = closed_context_turns(record.id, contexts).await?;
            for present in &mut seen.present {
                // The index may still name a large context's turn after the context closed, until
                // it reads the next capture: no closed occurrence's turn is this one's. A loop's
                // or a stall's `since` comes from the live sample and is never stale like that.
                if present.kind == WarningKind::LargeContext
                    && present
                        .marker
                        .as_ref()
                        .is_some_and(|marker| closed.contains(&(present.subject.clone(), marker.clone())))
                {
                    present.marker = None;
                }
            }
        }
        let rows: Vec<&Warning> = open.iter().filter(|row| row.box_id == Some(record.id)).collect();
        if seen.present.iter().any(|present| present.is_sampled()) {
            // A sample taken before a loop or stall was seen to end still shows it: no new
            // occurrence opens from it, as a pull request's does not from an older status.
            let closed = last_closed(Warning::box_id.eq(record.id)).await?;
            seen.present.retain(|present| {
                !present.is_sampled()
                    || rows
                        .iter()
                        .any(|row| row.kind == present.kind && row.subject == present.subject)
                    || closed
                        .get(&(present.kind, present.subject.clone()))
                        .and_then(|row| row.closed_at)
                        .is_none_or(|closed_at| seen.sampled_at.is_some_and(|at| at > closed_at))
            });
        }
        reconcile(record.user_id, Some(record.id), &rows, &seen.present, now, |row| {
            seen.observes(row.kind)
        })
        .await?;
    }

    let mut users: BTreeMap<u64, Vec<&BoxRecord>> = BTreeMap::new();
    for record in &records {
        users.entry(record.user_id).or_default().push(record);
    }
    for row in open.iter().filter(|row| row.kind == WarningKind::FailingPull) {
        users.entry(row.user_id).or_default();
    }
    for (user_id, records) in users {
        let mut seen = observe_pulls(&records).await?;
        let rows: Vec<&Warning> = open
            .iter()
            .filter(|row| row.user_id == user_id && row.kind == WarningKind::FailingPull)
            .collect();
        if !seen.present.is_empty() {
            let closed = last_closed(Warning::user_id.eq(user_id) & Warning::kind.eq(WarningKind::FailingPull)).await?;
            for present in &mut seen.present {
                // A status older than the open row (another Box's, whose newer one is gone)
                // cannot say the row's commit changed: it keeps the row, and splits nothing.
                if rows
                    .iter()
                    .any(|row| row.subject == present.subject && seen.checked_at[&present.subject] <= row.opened_at)
                {
                    present.marker = None;
                }
            }
            seen.present.retain(|present| {
                rows.iter().any(|row| row.subject == present.subject)
                    || closed
                        .get(&(present.kind, present.subject.clone()))
                        .and_then(|row| row.closed_at)
                        .is_none_or(|closed_at| seen.checked_at[&present.subject] > closed_at)
            });
        }
        reconcile(user_id, None, &rows, &seen.present, now, |row| {
            seen.observes(row.subject)
        })
        .await?;
    }

    Ok(())
}

/// The turns of a Box's closed large-context rows of `subjects`, by subject.
async fn closed_context_turns(box_id: u64, subjects: Vec<String>) -> laravel::Result<HashSet<(String, String)>> {
    Ok(Warning::query()
        .filter(
            Warning::box_id.eq(box_id)
                & Warning::kind.eq(WarningKind::LargeContext)
                & Warning::subject.is_in(subjects)
                & Warning::closed_at.is_not_null()
                & Warning::marker.is_not_null(),
        )
        .get()
        .await?
        .into_iter()
        .filter_map(|row| Some((row.subject, row.marker?)))
        .collect())
}

/// The latest closed row of each `(kind, subject)` among the rows `which` filters.
async fn last_closed(which: db::Condition) -> laravel::Result<HashMap<(WarningKind, String), Warning>> {
    let mut last: HashMap<(WarningKind, String), Warning> = HashMap::new();
    for row in Warning::query()
        .filter(which & Warning::closed_at.is_not_null())
        .get()
        .await?
    {
        let key = (row.kind, row.subject.clone());
        if last.get(&key).is_none_or(|known| known.closed_at < row.closed_at) {
            last.insert(key, row);
        }
    }

    Ok(last)
}

/// A condition the caches show now.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Present {
    kind: WarningKind,
    subject: String,
    marker: Option<String>,
}

impl Present {
    /// A loop or a stall, which the activity sample shows.
    fn is_sampled(&self) -> bool {
        matches!(self.kind, WarningKind::Looping | WarningKind::Stalled)
    }
}

/// What the tick decides by of an open row.
#[derive(Debug, Clone, Copy)]
struct Row<'a> {
    id: u64,
    kind: WarningKind,
    subject: &'a str,
    marker: Option<&'a str>,
}

impl<'a> From<&'a Warning> for Row<'a> {
    fn from(row: &'a Warning) -> Self {
        Self {
            id: row.id,
            kind: row.kind,
            subject: &row.subject,
            marker: row.marker.as_deref(),
        }
    }
}

/// What one run must do to the open rows of one Box, or of one person's pull requests.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Open(Present),
    /// The row's known marker changed: it closes and `present` opens.
    Split {
        id: u64,
        present: Present,
    },
    /// Seen again; `Some` fills a marker that was not known.
    Keep {
        id: u64,
        marker: Option<String>,
    },
    Close(u64),
}

/// The steps that bring `rows` (open, of one Box or one person's pull requests) to `present`.
/// `observed` says whether the caches would show a row's condition if it held.
fn steps(rows: &[Row], present: &[Present], observed: impl Fn(&Row) -> bool) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut matched = BTreeSet::new();
    for now in present {
        let row = rows
            .iter()
            .find(|row| row.kind == now.kind && row.subject == now.subject);
        match row {
            Some(row) if matched.contains(&row.id) => {}
            Some(row) => {
                matched.insert(row.id);
                match (row.marker, &now.marker) {
                    (Some(was), Some(is)) if was != is => steps.push(Step::Split {
                        id: row.id,
                        present: now.clone(),
                    }),
                    (None, Some(is)) => steps.push(Step::Keep {
                        id: row.id,
                        marker: Some(is.clone()),
                    }),
                    _ => steps.push(Step::Keep {
                        id: row.id,
                        marker: None,
                    }),
                }
            }
            None if steps.iter().any(
                |step| matches!(step, Step::Open(open) | Step::Split { present: open, .. } if open.kind == now.kind && open.subject == now.subject),
            ) => {}
            None => steps.push(Step::Open(now.clone())),
        }
    }
    for row in rows {
        if !matched.contains(&row.id) && observed(row) {
            steps.push(Step::Close(row.id));
        }
    }

    steps
}

async fn reconcile(
    user_id: u64,
    box_id: Option<u64>,
    rows: &[&Warning],
    present: &[Present],
    now: Timestamp,
    observed: impl Fn(&Row) -> bool,
) -> laravel::Result<()> {
    let rows: Vec<Row> = rows.iter().map(|row| Row::from(*row)).collect();
    for step in steps(&rows, present, observed) {
        match step {
            Step::Open(present) => open(user_id, box_id, &present, now).await?,
            Step::Split { id, present } => {
                // Only the run that closed the row opens the next one, so two writers cannot
                // reorder a split.
                if close(id, now).await? > 0 {
                    open(user_id, box_id, &present, now).await?;
                }
            }
            Step::Keep {
                id,
                marker: Some(marker),
            } => {
                update!(Warning::query().filter(Warning::id.eq(id)) {
                    last_seen_at: now,
                    marker: Some(marker),
                })
                .await?;
            }
            Step::Keep { id, marker: None } => {
                update!(Warning::query().filter(Warning::id.eq(id)) { last_seen_at: now }).await?;
            }
            Step::Close(id) => {
                close(id, now).await?;
            }
        }
    }

    Ok(())
}

async fn open(user_id: u64, box_id: Option<u64>, present: &Present, now: Timestamp) -> laravel::Result<()> {
    // The partial unique indexes keep one open row per condition, whatever ran beside.
    db::table("warnings")
        .insert_or_ignore([values! {
            user_id: user_id,
            box_id: box_id,
            kind: word(present.kind),
            subject: present.subject.as_str(),
            marker: present.marker.as_deref(),
            opened_at: now,
            last_seen_at: now,
        }])
        .await?;

    Ok(())
}

/// Closes the row if it is open; the number of rows closed.
async fn close(id: u64, now: Timestamp) -> laravel::Result<u64> {
    update!(Warning::query().filter(Warning::id.eq(id) & Warning::closed_at.is_null()) {
        closed_at: Some(now),
    })
    .await
}

/// The stored name of a kind, as the `Enum` derive stores it.
fn word(kind: WarningKind) -> &'static str {
    match kind {
        WarningKind::Looping => "looping",
        WarningKind::Stalled => "stalled",
        WarningKind::FailingPull => "failing_pull",
        WarningKind::LargeContext => "large_context",
    }
}

/// What one read of a Box's caches showed.
struct BoxSeen {
    present: Vec<Present>,
    /// T3 answered lately, so a thread or a large context it does not list is gone.
    t3_answers: bool,
    /// The activity sample is fresh too, so a thread's health it does not show is gone.
    sampled: bool,
    /// When the activity sample was taken.
    sampled_at: Option<Timestamp>,
}

impl BoxSeen {
    fn observes(&self, kind: WarningKind) -> bool {
        match kind {
            WarningKind::LargeContext => self.t3_answers,
            WarningKind::Looping | WarningKind::Stalled => self.t3_answers && self.sampled,
            WarningKind::FailingPull => false,
        }
    }
}

async fn observe(record: &BoxRecord, now: Timestamp) -> laravel::Result<BoxSeen> {
    let Some(reading) = dashboard::reading(record, now).await? else {
        return Ok(BoxSeen {
            present: Vec::new(),
            t3_answers: false,
            sampled: false,
            sampled_at: None,
        });
    };
    let mut present = Vec::new();
    for thread in &reading.threads {
        for kind in [WarningKind::LargeContext, WarningKind::Looping, WarningKind::Stalled] {
            if let Some((subject, marker)) = subject_of(kind, thread) {
                present.push(Present { kind, subject, marker });
            }
        }
    }

    Ok(BoxSeen {
        present,
        t3_answers: reading.t3_answers,
        sampled: reading.sampled,
        sampled_at: reading.sampled_at,
    })
}

/// The subject and marker of the thread's warning of `kind`, when it has one now: its large
/// context by the session's key and the turn since which it is large, its loop or stall by the
/// thread's key and the health's `since`.
fn subject_of(kind: WarningKind, thread: &dashboard::DashboardThread) -> Option<(String, Option<String>)> {
    match kind {
        WarningKind::LargeContext => {
            let context = thread.context.as_ref().filter(|context| context.is_large())?;
            Some((
                context.session.clone(),
                context.large_since_turn.map(|turn| turn.to_string()),
            ))
        }
        WarningKind::Looping | WarningKind::Stalled if dashboard::needs(&thread.live) => {
            match (kind, thread.live.health.as_ref()?) {
                (WarningKind::Looping, Health::Looping { since, .. }) => {
                    Some((thread.key.clone(), since.map(|since| since.to_string())))
                }
                (WarningKind::Stalled, Health::Stalled { since }) => {
                    Some((thread.key.clone(), Some(since.to_string())))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// What one person's Boxes' statuses show of their pull requests.
#[derive(Default)]
struct PullsSeen {
    present: Vec<Present>,
    /// Each pull request some cached status lists, by lower-case url, with the `checked_at` of
    /// the freshest such status, which says how it stands.
    checked_at: BTreeMap<String, Timestamp>,
    /// The repositories of the person's Boxes, lower-case `owner/name`.
    repositories: BTreeSet<String>,
}

impl PullsSeen {
    /// Whether the statuses would show the pull request failing if it did: a status lists it,
    /// the freshest deciding, or no Box of its repository is left. A status that does not list
    /// it says nothing: it lists ten at most, and another Box's never had it.
    fn observes(&self, url: &str) -> bool {
        self.checked_at.contains_key(url)
            || repository_of(url).is_none_or(|repository| !self.repositories.contains(&repository))
    }
}

/// `owner/name` of a pull request's url, lower-case: `…/owner/name/pull/5`.
fn repository_of(url: &str) -> Option<String> {
    let mut parts = url.trim_end_matches('/').rsplit('/');
    let (_number, pull, name, owner) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);

    (pull == "pull").then(|| format!("{owner}/{name}").to_ascii_lowercase())
}

/// The cached statuses hold GitHub's answers alone, each replacing the Box's last whole, so a
/// status says how its pull requests stood at its `checked_at`, however old.
async fn observe_pulls(records: &[&BoxRecord]) -> laravel::Result<PullsSeen> {
    let mut seen = PullsSeen::default();
    let mut freshest: BTreeMap<String, (Timestamp, PullStatus)> = BTreeMap::new();
    for record in records {
        // A Box for a link has no repository, so no pull request either.
        let Some(repository) = record.target()?.repository().map(ToString::to_string) else {
            continue;
        };
        seen.repositories.insert(repository.to_ascii_lowercase());
        let Some((status, at)) = pull_status::cached(record)
            .await?
            .and_then(|status| status.checked_at.filter(|_| !status.stale).map(|at| (status, at)))
        else {
            continue;
        };
        for pull in status.pulls {
            let url = pull.url.to_ascii_lowercase();
            if freshest.get(&url).is_none_or(|(known, _)| *known < at) {
                freshest.insert(url, (at, pull));
            }
        }
    }
    for (url, (at, pull)) in freshest {
        if matches!(pull.state, PullState::Open | PullState::Draft) && pull.checks == Checks::Failing {
            seen.present.push(Present {
                kind: WarningKind::FailingPull,
                subject: url.clone(),
                marker: Some(pull.head_sha),
            });
        }
        seen.checked_at.insert(url, at);
    }

    Ok(seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row<'a>(id: u64, kind: WarningKind, subject: &'a str, marker: Option<&'a str>) -> Row<'a> {
        Row {
            id,
            kind,
            subject,
            marker,
        }
    }

    fn present(kind: WarningKind, subject: &str, marker: Option<&str>) -> Present {
        Present {
            kind,
            subject: subject.to_owned(),
            marker: marker.map(str::to_owned),
        }
    }

    use WarningKind::{LargeContext, Looping};

    #[test]
    fn a_known_marker_that_changes_is_a_new_occurrence_and_an_unknown_one_is_none() {
        let large = row(1, LargeContext, "s", None);
        assert_eq!(
            steps(&[large], &[present(LargeContext, "s", Some("4"))], |_| true),
            [Step::Keep {
                id: 1,
                marker: Some("4".to_owned())
            }],
            "the first known marker fills the row's"
        );
        let named = row(1, LargeContext, "s", Some("4"));
        assert_eq!(
            steps(&[named], &[present(LargeContext, "s", None)], |_| true),
            [Step::Keep { id: 1, marker: None }],
            "an unknown marker never splits"
        );
        assert_eq!(
            steps(&[named], &[present(LargeContext, "s", Some("9"))], |_| true),
            [Step::Split {
                id: 1,
                present: present(LargeContext, "s", Some("9"))
            }]
        );
    }

    #[test]
    fn an_absent_condition_closes_only_where_it_was_observed() {
        let looping = row(1, Looping, "t", Some("since"));
        assert_eq!(steps(&[looping], &[], |_| false), []);
        assert_eq!(steps(&[looping], &[], |_| true), [Step::Close(1)]);
        assert_eq!(
            steps(&[], &[present(Looping, "t", None), present(Looping, "t", None)], |_| {
                true
            }),
            [Step::Open(present(Looping, "t", None))],
            "one row per condition"
        );
    }

    #[test]
    fn a_pull_request_closes_on_a_status_that_lists_it_or_when_no_box_of_its_repository_is_left() {
        let url = "https://github.com/o/r/pull/5";
        let mut seen = PullsSeen::default();
        seen.repositories.insert("o/r".to_owned());
        assert!(!seen.observes(url), "no status lists it: not seen");
        seen.checked_at.insert(url.to_owned(), Timestamp::UNIX_EPOCH);
        assert!(seen.observes(url), "a status lists it");
        assert!(PullsSeen::default().observes(url), "no Box of its repository is left");
        assert_eq!(repository_of(url).as_deref(), Some("o/r"));
        assert_eq!(repository_of("https://github.com/O/R/pull/5/").as_deref(), Some("o/r"));
    }
}
