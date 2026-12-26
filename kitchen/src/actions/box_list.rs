//! The rows of the Box list, for the page and for `sc box list` (#302), and one Box as
//! `sc box show` shows it. The page and the API render the same [`BoxRow`].

use serde::Serialize;
use serde_json::Value;

use crate::actions::archives;
use crate::actions::box_keep;
use crate::actions::boxes::Access;
use crate::actions::github::{self, IssueState};
use crate::actions::launch::{LINK_KIND, Target};
use crate::actions::pairing;
use crate::actions::sc;
use crate::actions::visibility::{self, Viewer};
use crate::actions::workstation_links;
use crate::http::handlers::home;
use crate::http::handlers::launch::{job_summary, target_props};
use crate::models::{Archive, BoxId, BoxRecord, Job, JobKind, LaunchResult, TargetState, User, Work};

/// Which Boxes a list shows. An unknown word is the person's own Boxes. The Dashboard without a
/// word shows `Active`; `sc box list` and the MCP tool, `Mine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    /// The person's Boxes that run, are being launched, or whose state Sandcastle did not say.
    Active,
    Mine,
    Others,
    Deleted,
}

impl View {
    pub fn of(word: Option<&str>) -> Self {
        match word {
            Some("active") => Self::Active,
            Some("others") => Self::Others,
            Some("deleted") => Self::Deleted,
            _ => Self::Mine,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Mine => "mine",
            Self::Others => "others",
            Self::Deleted => "deleted",
        }
    }
}

/// One Box of the list.
#[derive(Debug, Clone, Serialize)]
pub struct BoxRow {
    /// The Box's visible ID, such as `B-42`.
    pub id: BoxId,
    pub machine: String,
    /// The Machine's Sandcastle Path, as `sc connect` takes it.
    pub path: String,
    pub target: Value,
    pub title: Option<String>,
    /// For `sc`, asked live when the person's token is at hand; else, and always on the page, as
    /// the App's webhooks last said. The page loads the live state later from `/boxes/{machine}/status`.
    pub issue_state: Option<IssueState>,
    pub launcher: Option<String>,
    pub mine: bool,
    /// Whether the person reaches the Box: only then a page offers its terminal and a pairing link.
    pub reach: bool,
    /// `running`, `stopped`, `absent`, or `unknown` when Sandcastle did not answer.
    pub state: &'static str,
    pub launched_at: String,
    pub launch_job: Option<u64>,
    pub last_launch: Option<LaunchResult>,
    pub paired_at: Option<String>,
    pub work: Option<Work>,
    /// The Box's newest job.
    pub job: Option<Value>,
    pub herdr_link: Option<String>,
    /// The Box's Link to, on the launcher's own rows alone: another person's Workstations are
    /// theirs.
    pub link_to: Option<LinkTo>,
    /// Keep this, on the launcher's own Link Box alone (ADR-0008, decision 21).
    pub keep: Option<box_keep::Offer>,
    /// Whether the Box's newest job is a launch that has not finished.
    #[serde(skip)]
    pub launching: bool,
}

impl BoxRow {
    /// A row of the `Active` view. A state Sandcastle did not say keeps the row: not knowing is
    /// not stopped.
    pub fn active(&self) -> bool {
        self.launching || matches!(self.state, "running" | "unknown")
    }
}

/// A Box's Link to as its launcher's card shows it: the choice (`auto`, `none` or `W-<n>`) and
/// the name of the Workstation that links the Box now, `None` for none.
#[derive(Debug, Clone, Serialize)]
pub struct LinkTo {
    pub choice: String,
    pub workstation: Option<String>,
}

/// The pairing links a person asked a Box for, while they are valid.
#[derive(Debug, Clone, Serialize)]
pub struct Pairing {
    pub pairing_url: String,
    pub app_link: String,
    pub minutes_left: i64,
}

/// One Box as `sc box show` and `sc box log` read it.
#[derive(Debug, Clone, Serialize)]
pub struct ShownBox {
    #[serde(flatten)]
    pub row: BoxRow,
    /// Only for a person who reaches the Box, and only the links that person asked for.
    pub pairing: Option<Pairing>,
}

const SANDCASTLE_SILENT: &str = "Sandcastle did not answer, so the states of the Boxes are unknown.";
const SANDCASTLE_SILENT_LATELY: &str =
    "Sandcastle did not answer lately, so the states of the Boxes are the last it gave.";
/// A kept listing older than this is old: a failure beside it has its own line, and the
/// Dashboard shows its age (`STATES_OLD_MS` in `pages/Dashboard.tsx`).
const STATES_OLD_SECONDS: i64 = 45;

/// Where the states of a list's Boxes come from.
#[derive(Debug, Clone, Copy)]
pub enum States<'a> {
    /// `sc ls`, asked now.
    Asked,
    /// The listing `sc ls` last gave, so that the Dashboard waits for no Sandcastle. One that is
    /// missing or old is asked for behind the page ([`sc::refresh_behind`]).
    Kept(&'a sc::Kept),
    /// The listing `sc ls` last gave, with nothing asked behind it: for a poll of an idle tab.
    KeptOnly(&'a sc::Kept),
}

/// The Boxes of a view that the person sees, newest launch first, and the line to show when
/// Sandcastle did not answer. The deleted view lists no Box: its rows are [`deleted`]. With
/// `ask_github` a row's issue state and title are GitHub's live answer.
pub async fn listed(
    viewer: &mut Viewer<'_>,
    view: View,
    herdr: bool,
    ask_github: bool,
    states: States<'_>,
) -> laravel::Result<(Vec<BoxRow>, Option<String>)> {
    let seen = seen(viewer, view).await?;
    let (mut rows, error) = rows(viewer, seen, herdr, ask_github, states).await?;
    if view == View::Active {
        rows.retain(BoxRow::active);
    }

    Ok((rows, error))
}

/// The records of a view that the person sees, newest launch first, before Sandcastle is asked
/// about them: `Active` is still all of the person's own.
pub async fn seen(viewer: &mut Viewer<'_>, view: View) -> laravel::Result<Vec<(BoxRecord, Access)>> {
    if view == View::Deleted {
        return Ok(Vec::new());
    }
    let records = BoxRecord::query()
        .filter(if matches!(view, View::Active | View::Mine) {
            BoxRecord::user_id.eq(viewer.user.id)
        } else {
            BoxRecord::user_id.ne(viewer.user.id)
        })
        .order_by(BoxRecord::launched_at.desc())
        .get()
        .await?;
    let mut seen = Vec::new();
    for record in records {
        let access = viewer
            .lists(record.user_id, record.audience(), record.target()?.repository())
            .await?;
        if access.can_see() {
            seen.push((record, access));
        }
    }

    Ok(seen)
}

/// The deleted Boxes whose archives the person may read. The person's token is needed only when
/// an archive of someone else exists.
pub async fn deleted(viewer: &mut Viewer<'_>) -> laravel::Result<Vec<(Archive, Access)>> {
    let user = viewer.user;
    if let Err(needed) = viewer.token().await
        && archives::any_of_others(user).await?
    {
        return Err(needed);
    }

    archives::readable_by(viewer).await
}

/// A Box the person sees, with its launch job and, for a person who reaches it, the pairing links
/// they asked for. A Box they do not see is a `404`.
pub async fn shown(viewer: &mut Viewer<'_>, machine: &str, herdr: bool) -> laravel::Result<ShownBox> {
    let record = viewer.find_box(machine).await?;
    let access = viewer
        .access(record.user_id, record.audience(), record.target()?.repository())
        .await?;
    let pairing = match access.can_reach() {
        true => pairing::kept_asked(&record.machine, viewer.user.id)
            .await?
            .map(|links| Pairing {
                minutes_left: links.minutes_left(),
                pairing_url: links.pairing_url,
                app_link: links.app_link,
            }),
        false => None,
    };
    let (mut rows, _) = rows(viewer, vec![(record, access)], herdr, true, States::Asked).await?;

    Ok(ShownBox {
        row: rows.remove(0),
        pairing,
    })
}

/// The Box's newest launch job: the one its launch log page shows.
pub async fn launch_job(record: &BoxRecord) -> laravel::Result<Option<Job>> {
    let (owner, repo) = record.owner_and_repo()?;
    Job::query()
        .filter(
            Job::machine.eq(&record.machine)
                & Job::kind.eq(JobKind::Launch)
                & Job::owner.eq(&owner)
                & Job::repo.eq(&repo),
        )
        .order_by(Job::id.desc())
        .first()
        .await
}

/// The rows of Boxes the person sees, with what Sandcastle says of each Machine, the newest job,
/// and where the issue or pull request stands: on GitHub with `ask_github`, else as stored. One
/// row per record, in their order.
pub async fn rows(
    viewer: &mut Viewer<'_>,
    seen: Vec<(BoxRecord, Access)>,
    herdr: bool,
    ask_github: bool,
    states: States<'_>,
) -> laravel::Result<(Vec<BoxRow>, Option<String>)> {
    if seen.is_empty() {
        return Ok((Vec::new(), None));
    }

    let asked;
    let (machines, error): (Option<&[sc::Machine]>, _) = match states {
        States::Asked => {
            asked = sc::machines().await.ok();
            (asked.as_deref(), asked.is_none().then_some(SANDCASTLE_SILENT))
        }
        States::Kept(kept) | States::KeptOnly(kept) => {
            if matches!(states, States::Kept(_)) && kept.due() {
                sc::refresh_behind()?;
            }
            let silent = match (kept.failed_at, kept.age()) {
                (None, _) => None,
                (Some(_), None) => Some(SANDCASTLE_SILENT),
                (Some(_), Some(age)) if age >= STATES_OLD_SECONDS => Some(SANDCASTLE_SILENT_LATELY),
                (Some(_), Some(_)) => None,
            };
            (kept.machines.as_deref(), silent)
        }
    };
    let names: Vec<&str> = seen.iter().map(|(record, _)| record.machine.as_str()).collect();
    let jobs = Job::query()
        .filter(Job::machine.is_in(names))
        .order_by(Job::id.desc())
        .get()
        .await?;
    let launcher_ids: Vec<u64> = seen.iter().map(|(record, _)| record.user_id).collect();
    let launchers = User::query().filter(User::id.is_in(launcher_ids)).get().await?;
    let project = sc::project()?;
    let own = if seen.iter().any(|(record, _)| record.user_id == viewer.user.id) {
        Some(workstation_links::Owned::of(viewer.user.id).await?)
    } else {
        None
    };

    let own_links: Vec<u64> = seen
        .iter()
        .filter(|(record, _)| record.kind == LINK_KIND && record.user_id == viewer.user.id)
        .map(|(record, _)| record.id)
        .collect();
    let mut kept = box_keep::kept_in(own_links).await?;

    let mut boxes = Vec::new();
    for (record, access) in seen {
        let target = record.target()?;
        // Where the issue stands is a detail of the row: GitHub failing to say must not fail
        // the list.
        let issue = match (target.number(), target.repository()) {
            (Some(number), Some(repository)) if ask_github => match viewer.token().await {
                Ok(token) => github::issue(token, repository, number).await.unwrap_or(None),
                Err(_) => None,
            },
            _ => None,
        };
        // GitHub refused the launcher the repository lately: the title and issue state a webhook
        // recorded are not theirs to see either, and the row shows the target alone.
        let denied = match target.repository() {
            Some(repository) if issue.is_none() && record.user_id == viewer.user.id => {
                visibility::denied(record.user_id, repository).await?
            }
            _ => false,
        };
        let (issue_state, title) = match issue {
            Some(issue) => (Some(issue.state), Some(issue.title)),
            None if denied => (None, None),
            None => (record.target_state.map(issue_state), record.title.clone()),
        };
        let state = home::state(machines, &record.machine);
        let newest = jobs.iter().find(|job| job.machine == record.machine);
        let work = record.work_since_launch();
        let (owner, repo) = record.owner_and_repo()?;
        let link_to = own
            .as_ref()
            .filter(|_| record.user_id == viewer.user.id && record.kind != LINK_KIND)
            .map(|own| LinkTo {
                choice: record.link_to().word(),
                workstation: own.resolve(&record).map(|workstation| workstation.name.clone()),
            });
        let keep = match &target {
            Target::Link(link) if record.user_id == viewer.user.id => {
                Some(box_keep::offer(&record, link.url().as_str(), kept.remove(&record.id)))
            }
            _ => None,
        };
        boxes.push(BoxRow {
            link_to,
            keep,
            id: record.box_id(),
            path: format!("{project}/{}", record.machine),
            target: target_props(&target),
            issue_state,
            title,
            launcher: launchers
                .iter()
                .find(|user| user.id == record.user_id)
                .map(|user| user.login.clone()),
            mine: record.user_id == viewer.user.id,
            reach: access.can_reach(),
            state,
            launched_at: record.launched_at.to_string(),
            launch_job: jobs
                .iter()
                .find(|job| {
                    job.machine == record.machine
                        && job.kind == JobKind::Launch
                        && job.owner == owner
                        && job.repo == repo
                })
                .map(|job| job.id),
            last_launch: record.last_launch,
            paired_at: record.paired_at.map(|at| at.to_string()),
            work,
            job: newest.map(job_summary),
            launching: newest.is_some_and(|job| job.kind == JobKind::Launch && job.state.is_unfinished()),
            herdr_link: (herdr && state == "running")
                .then(|| format!("herdr-add://sc/{}/{}", project.trim_start_matches('/'), record.machine)),
            machine: record.machine,
        });
    }

    Ok((boxes, error.map(str::to_owned)))
}

fn issue_state(stored: TargetState) -> IssueState {
    match stored {
        TargetState::Open => IssueState::Open,
        TargetState::Closed => IssueState::Closed,
        TargetState::Merged => IssueState::Merged,
    }
}
