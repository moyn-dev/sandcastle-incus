//! The Dashboard's cards (#567): one per Box of the view, each built for its viewer and complete,
//! and the panels beside them. The first response of the Dashboard holds every card, and its
//! stream (`http::handlers::dashboard_streams`) sends each card again only when its `v` changes.
//!
//! Who may see what is a [`Decision`], made with the functions a page request uses: the
//! Boxes others launched that the person sees (`Viewer::lists`), the archives and counts as
//! `GET /` has them, and whether membership lets the T3 part show. A [`frame`] is then built from
//! stored state alone: the Kitchen's records, the kept `sc ls` listing, the caches the ticks and
//! samplers fill. Only the page load asks GitHub for pull request statuses behind the answer
//! ([`Statuses::AskBehind`]); a frame of the stream asks nobody.

use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex, PoisonError};

use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::actions::attention::{self, Kept};
use crate::actions::box_activity::{self, BoxActivity};
use crate::actions::box_changes;
use crate::actions::box_list::{self, BoxRow, States, View};
use crate::actions::box_usage::{self, BoxUsage, History};
use crate::actions::boxes::Access;
use crate::actions::dashboard::{self, Attention, BoxThreads};
use crate::actions::others_counts::Others;
use crate::actions::pull_status::{self, BoxStatus};
use crate::actions::visibility::{self, Viewer};
use crate::actions::{archives, pairing, sc, t3, warnings};
use crate::http::handlers::archives::summary;
use crate::models::{Archive, BoxRecord, Job, JobState, User};

/// The shape of a frame. A page that reads another reloads.
pub const PROTOCOL: u32 = 1;

/// The Kitchen that built a frame. A page that sees another one reloads, so it runs the
/// Kitchen's own scripts.
pub fn version() -> String {
    format!("{}+{}", crate::build::VERSION, crate::build::COMMIT)
}

/// How many Boxes each of the Dashboard's views holds. Others' Boxes and deleted ones are counted
/// only with a GitHub token at hand, since the Dashboard never sends a person through GitHub to
/// count. They are `None` while no count younger than five minutes is stored (`others_counts`).
#[derive(Debug, Clone, Serialize)]
pub struct Counts {
    pub active: usize,
    pub mine: usize,
    pub others: Option<usize>,
    pub deleted: Option<usize>,
}

/// Whether the T3 part of the cards of Boxes the person reaches may show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum T3Allowed {
    Yes,
    /// The membership did not settle from what is stored: the stream's first frame decides.
    Unsettled,
    /// The membership is lost or could not be confirmed: no T3 part, and no way onto a Box.
    No,
}

/// What the person may see on the Dashboard now, decided with live answers.
#[derive(Debug, Clone)]
pub struct Decision {
    pub view: View,
    /// The Boxes of others the view lists, by record id. The person's own are always seen.
    pub others: HashMap<u64, Access>,
    /// The Deleted view's archives, by id.
    pub archives: Vec<(u64, Access)>,
    pub t3: T3Allowed,
    /// What is known of the numbers of others' Boxes, archives and jobs (`others_counts`).
    pub others_counts: Others,
    pub github_error: Option<&'static str>,
}

/// Decides what `viewer` may see in `view`, as `GET /` does: GitHub is asked live for every Box
/// of someone else. The counts are those a count behind the page stored (`others_counts`).
pub async fn decide(
    viewer: &mut Viewer<'_>,
    view: View,
    t3: T3Allowed,
    others_counts: Others,
) -> laravel::Result<Decision> {
    let mut others = HashMap::new();
    if view == View::Others {
        for (record, access) in box_list::seen(viewer, View::Others).await? {
            others.insert(record.id, access);
        }
    }
    let mut archives = Vec::new();
    if view == View::Deleted {
        for (archive, access) in box_list::deleted(viewer).await? {
            archives.push((archive.id, access));
        }
    }
    Ok(Decision {
        view,
        others,
        archives,
        t3,
        others_counts,
        github_error: viewer.github_error(),
    })
}

/// A card's status: the pull request status, with the Box's CPU and memory and its agents'
/// activity from the stored samples beside it, and its T3 threads as the `t3-attention` tick
/// last read them. `GET /boxes/{machine}/status` answers the same. The activity's and the
/// threads' texts were redacted before they were stored.
#[derive(Debug, Serialize)]
pub struct RowStatus {
    #[serde(flatten)]
    pub status: BoxStatus,
    pub usage: Option<BoxUsage>,
    pub activity: Option<BoxActivity>,
    pub threads: Option<BoxThreads>,
    /// What a relaunch would bring (#548), from the kept state and GitHub's cached answers.
    pub changes: Option<box_changes::Summary>,
}

impl RowStatus {
    pub async fn of(
        record: &BoxRecord,
        status: BoxStatus,
        usage: Option<BoxUsage>,
        activity: Option<BoxActivity>,
        changes: Option<box_changes::Summary>,
    ) -> laravel::Result<Self> {
        Ok(Self {
            status,
            usage,
            activity,
            threads: dashboard::threads(record).await?,
            changes,
        })
    }
}

/// What a card shows of the Box's T3, from the tick's last read: what the list view of
/// `/boxes/{machine}/t3` answers, without links, which only the T3 sheet asks for.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum T3Part {
    /// The first response could not settle the membership: the stream's first frame brings it.
    Checking,
    Off,
    Unavailable,
    Read {
        devices: Vec<t3::Device>,
        threads: Vec<t3::Thread>,
        /// An unused pairing link the person asked for, with its expiry.
        unused_link: bool,
        expires_at: Option<String>,
        observed_at: Timestamp,
        stale: bool,
    },
}

impl T3Part {
    async fn of(record: &BoxRecord, user: &User) -> laravel::Result<Self> {
        Ok(match attention::kept(record).await? {
            Kept::Stopped => Self::Off,
            Kept::Unread => Self::Unavailable,
            Kept::Read {
                state,
                observed_at,
                stale,
            } => {
                let links = pairing::for_viewer(record, user, &state).await?;
                let expires_at = links.as_ref().map(|(_, entry)| entry.expires_at.clone());
                Self::Read {
                    unused_link: links.is_some(),
                    expires_at,
                    devices: state.devices,
                    threads: state.threads,
                    observed_at,
                    stale,
                }
            }
        })
    }
}

#[derive(Serialize)]
struct CardBody {
    #[serde(flatten)]
    row: BoxRow,
    status: RowStatus,
    /// `None` for a Box the person does not reach.
    t3: Option<T3Part>,
}

/// One Box's card for its viewer: its row, status and T3 part, and `v`, a hash of them as they
/// are serialized. Each holds times, never ages, so a card whose data did not change keeps its
/// `v` and is not sent again.
#[derive(Serialize)]
pub struct Card {
    #[serde(flatten)]
    body: CardBody,
    pub v: String,
}

impl Card {
    fn of(body: CardBody) -> laravel::Result<Self> {
        let v = hash(&serde_json::to_vec(&body)?);
        Ok(Self { body, v })
    }

    pub fn machine(&self) -> &str {
        &self.body.row.machine
    }
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// What the Dashboard shows beside the cards, each sent again only when it changed.
#[derive(Debug, Serialize)]
pub struct Panels {
    pub counts: Counts,
    /// When others' Boxes and archives were counted, for the age the page shows beside the counts.
    pub counts_as_of: Option<Timestamp>,
    /// How many unfinished jobs the person sees, for the navigation's badge, as
    /// `job_list::running` counts them.
    pub running_jobs: Option<usize>,
    /// How many of those are the person's own. The stream counts these alone and sends
    /// `running_jobs` without others' (`Others::NoToken`): the page adds others' from its load.
    pub own_running_jobs: usize,
    /// `None` on the Deleted view, which shows no threads.
    pub attention: Option<Attention>,
    /// The person's warnings not dismissed, for the navigation's badge.
    pub warnings: u64,
    pub archives: Vec<Value>,
    pub banners: Banners,
}

impl Panels {
    /// Each panel as it is sent, by name.
    pub fn parts(&self) -> laravel::Result<BTreeMap<&'static str, Value>> {
        Ok(BTreeMap::from([
            ("counts", serde_json::to_value(&self.counts)?),
            ("counts_as_of", serde_json::to_value(self.counts_as_of)?),
            ("running_jobs", serde_json::to_value(self.running_jobs)?),
            ("own_running_jobs", serde_json::to_value(self.own_running_jobs)?),
            ("attention", serde_json::to_value(&self.attention)?),
            ("warnings", serde_json::to_value(self.warnings)?),
            ("archives", serde_json::to_value(&self.archives)?),
            ("banners", serde_json::to_value(&self.banners)?),
        ]))
    }
}

#[derive(Debug, Serialize)]
pub struct Banners {
    /// Set when Sandcastle did not answer, so the states are unknown or old.
    pub sandcastle_error: Option<String>,
    /// When Sandcastle gave the states. The page shows their age once they are old.
    pub states_as_of: Option<Timestamp>,
    pub github_error: Option<&'static str>,
}

/// Everything the Dashboard shows in one view for one person.
#[derive(Serialize)]
pub struct Frame {
    pub protocol: u32,
    pub version: String,
    /// The Kitchen's clock when it was built, which the page ages the T3 reads from.
    pub now: Timestamp,
    /// When the Kitchen last decided what the person may see, which the page holds this frame
    /// for at most 45 seconds after. A page load decides as it builds; a stream at its rechecks.
    pub authorized_at: Timestamp,
    /// The cards' machines, in the order the page shows them.
    pub order: Vec<String>,
    pub cards: Vec<Card>,
    pub panels: Panels,
    /// `sc ls` is asked behind the page load: the stream brings what it answers.
    #[serde(skip)]
    pub states_refreshing: bool,
}

/// The samples a stream's frames read, kept between them so that an idle pass reads none.
#[derive(Default)]
pub struct Samples {
    usage: History<box_usage::Sample>,
    activity: History<box_activity::Sample>,
}

/// Whose people the process-wide maps of the Dashboard hold: the process's. Tests run Kitchens
/// of their own on their own threads, whose ids are not one person.
#[cfg(not(feature = "testing"))]
pub type Scope = ();
#[cfg(feature = "testing")]
pub type Scope = std::thread::ThreadId;

#[cfg(not(feature = "testing"))]
pub fn scope() -> Scope {}

#[cfg(feature = "testing")]
pub fn scope() -> Scope {
    std::thread::current().id()
}

/// The samples each person's last page load read, kept in this process for their next one, so a
/// load reads only what was sampled since (#567).
static PAGE_SAMPLES: LazyLock<Mutex<HashMap<(Scope, u64), Samples>>> = LazyLock::new(Mutex::default);

impl Samples {
    /// What the person's last page load read, or none. A load that runs beside another of the
    /// same person reads its own.
    pub fn of_page(user: &User) -> Self {
        let mut kept = PAGE_SAMPLES.lock().unwrap_or_else(PoisonError::into_inner);
        kept.remove(&(scope(), user.id)).unwrap_or_default()
    }

    /// Keeps what a page load read for the person's next one.
    pub fn keep_for_page(self, user: &User) {
        let mut kept = PAGE_SAMPLES.lock().unwrap_or_else(PoisonError::into_inner);
        kept.insert((scope(), user.id), self);
    }
}

/// Where the pull request statuses of a frame come from.
pub enum Statuses<'v, 'a> {
    /// A page load: GitHub is asked behind a status older than 20 seconds with the person's token
    /// (`pull_status::of`), and `sc ls` behind an old listing.
    AskBehind(&'v mut Viewer<'a>),
    /// The stream: what is cached, and nothing is asked. `allowed` holds, by
    /// `visibility::answer_key`, the repositories the stream's own recheck found the person may
    /// read, with when: their own cards show GitHub's cached fields for those alone. `refused`
    /// holds those it found the person may not read, with when: they apply as a stored refusal
    /// does, stored or not.
    Kept {
        allowed: HashMap<String, Timestamp>,
        refused: HashMap<String, Timestamp>,
    },
}

/// The frame of `decision` for `user` now.
pub async fn frame(
    user: &User,
    decision: &Decision,
    herdr: bool,
    mut statuses: Statuses<'_, '_>,
    samples: &mut Samples,
) -> laravel::Result<Frame> {
    let kept = sc::kept().await?;
    let states = match statuses {
        Statuses::AskBehind(_) => States::Kept(&kept),
        Statuses::Kept { .. } => States::KeptOnly(&kept),
    };
    // Rows ask no GitHub, so this viewer never reads a token.
    let mut rows_viewer = Viewer::held(None, user);

    let own = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(user.id))
        .order_by(BoxRecord::launched_at.desc())
        .get()
        .await?;
    let mut records: HashMap<String, BoxRecord> = own
        .iter()
        .map(|record| (record.machine.clone(), record.clone()))
        .collect();
    let own_ids: Vec<u64> = own.iter().map(|record| record.id).collect();
    let own = own.into_iter().map(|record| (record, Access::Launcher)).collect();
    let (mine, mine_error) = box_list::rows(&mut rows_viewer, own, herdr, false, states).await?;
    let (mut counts, counts_as_of) = counts(user, &mine, decision.others_counts).await?;
    // Listing rows starts `sc ls` behind the page (`box_list::rows`), the person's own whatever
    // the view; a view without any starts none.
    let mut states_listed = !mine.is_empty();
    let (mut rows, sandcastle_error) = match decision.view {
        View::Active => (mine.into_iter().filter(BoxRow::active).collect(), mine_error),
        View::Mine => (mine, mine_error),
        View::Others => {
            let ids: Vec<u64> = decision.others.keys().copied().collect();
            let others = BoxRecord::query()
                .filter(BoxRecord::id.is_in(ids) & BoxRecord::user_id.ne(user.id))
                .order_by(BoxRecord::launched_at.desc())
                .get()
                .await?;
            let seen: Vec<(BoxRecord, Access)> = others
                .into_iter()
                .filter_map(|record| Some((record.clone(), *decision.others.get(&record.id)?)))
                .collect();
            records.extend(seen.iter().map(|(record, _)| (record.machine.clone(), record.clone())));
            box_list::rows(&mut rows_viewer, seen, herdr, false, states).await?
        }
        View::Deleted => (Vec::new(), None),
    };
    // A view that lists others' Boxes or archives counts its rows.
    let listed = decision.github_error.is_none();
    if decision.others_counts != Others::NoToken {
        match decision.view {
            View::Others => counts.others = listed.then_some(rows.len()),
            View::Deleted => counts.deleted = listed.then_some(decision.archives.len()),
            View::Active | View::Mine => {}
        }
    }

    let ids: Vec<u64> = rows.iter().map(|row| records[&row.machine].id).collect();
    let usage = box_usage::of_boxes(&mut samples.usage, &ids).await?;
    // The attention panel counts the activity of all the person's own Boxes, so it is read once
    // for them and the cards.
    let mut read = ids.clone();
    read.extend(own_ids.iter().filter(|id| !ids.contains(id)));
    let activity = box_activity::of_boxes(&mut samples.activity, &read).await?;
    let shown: Vec<BoxRecord> = rows.iter().map(|row| records[&row.machine].clone()).collect();
    // What a relaunch changes is a line on the card: an error loses the line, not the cards.
    let mut changes = box_changes::summaries(&shown)
        .await
        .inspect_err(|error| tracing::warn!(%error, "what a relaunch changes was not read"))
        .unwrap_or_default();
    // A refusal the stream's own recheck brought hides the title and issue state of the person's
    // own rows as a stored one does (`box_list`), whether it was stored or not.
    if let Statuses::Kept { refused, .. } = &statuses {
        for row in &mut rows {
            let record = &records[&row.machine];
            if record.user_id == user.id && refused.contains_key(&visibility::answer_key(&record.target()?.repository))
            {
                row.title = None;
                row.issue_state = None;
            }
        }
    }
    let mut statuses = match &mut statuses {
        Statuses::AskBehind(viewer) => pull_status::of_all(viewer, &shown).await?,
        Statuses::Kept { allowed, refused } => pull_status::kept(user, &shown, allowed, refused).await?,
    };
    let mut cards = Vec::with_capacity(rows.len());
    for mut row in rows {
        let record = &records[&row.machine];
        let status = statuses.remove(&record.id).expect("a status for every shown Box");
        let status = RowStatus::of(
            record,
            status,
            usage.get(&record.id).cloned(),
            activity.get(&record.id).cloned(),
            changes.remove(&record.id),
        )
        .await?;
        let t3 = match (row.reach, decision.t3) {
            (false, _) | (true, T3Allowed::No) => None,
            (true, T3Allowed::Unsettled) => Some(T3Part::Checking),
            (true, T3Allowed::Yes) => Some(T3Part::of(record, user).await?),
        };
        // Without the membership there is no way onto a Box (`actions::reach`).
        row.reach &= decision.t3 != T3Allowed::No;
        cards.push(Card::of(CardBody { row, status, t3 })?);
    }

    let mut archives = Vec::new();
    for (id, access) in &decision.archives {
        if let Some(archive) = Archive::find(*id).await? {
            archives.push(summary(&archive, *access).await?);
        }
    }
    let attention = match decision.view {
        View::Deleted => None,
        _ => Some(dashboard::attention(&mut Viewer::held(None, user), &activity).await?),
    };
    let own_running = Job::query()
        .filter(Job::state.is_in(JobState::UNFINISHED) & Job::user_id.eq(user.id))
        .count()
        .await? as usize;
    states_listed |= !cards.is_empty();
    let states_refreshing = kept.due() && states_listed;

    Ok(Frame {
        protocol: PROTOCOL,
        version: version(),
        now: Timestamp::from(laravel::now()),
        authorized_at: Timestamp::from(laravel::now()),
        order: cards.iter().map(|card| card.machine().to_owned()).collect(),
        cards,
        panels: Panels {
            counts,
            counts_as_of,
            running_jobs: match decision.others_counts {
                Others::Known(others) => Some(own_running + others.running),
                Others::NoToken => Some(own_running),
                Others::NotKnown => None,
            },
            own_running_jobs: own_running,
            attention,
            warnings: warnings::count(user).await?,
            archives,
            banners: Banners {
                sandcastle_error,
                states_as_of: kept.observed_at,
                github_error: decision.github_error,
            },
        },
        states_refreshing,
    })
}

/// The counts of the person's own Boxes, and of others' and deleted ones as `others` stored them,
/// with the time they were counted.
async fn counts(user: &User, mine: &[BoxRow], others: Others) -> laravel::Result<(Counts, Option<Timestamp>)> {
    let (others_boxes, deleted, counted_at) = match others {
        Others::Known(others) => (
            Some(others.boxes),
            Some(own_deleted(user).await? + others.deleted),
            Some(others.at),
        ),
        Others::NoToken | Others::NotKnown => (None, None, None),
    };
    let counts = Counts {
        active: mine.iter().filter(|row| row.active()).count(),
        mine: mine.len(),
        others: others_boxes,
        deleted,
    };

    Ok((counts, counted_at))
}

async fn own_deleted(user: &User) -> laravel::Result<usize> {
    Ok(archives::deleted()
        .await?
        .iter()
        .filter(|archive| archive.user_id == user.id)
        .count())
}
