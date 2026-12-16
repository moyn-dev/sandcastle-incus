//! The rows of the Box list, for the page and for `sc box list` (#302), and one Box as
//! `sc box show` shows it. The page and the API render the same [`BoxRow`].

use serde::Serialize;
use serde_json::Value;

use crate::actions::archives;
use crate::actions::boxes::Access;
use crate::actions::github::{self, IssueState};
use crate::actions::pairing;
use crate::actions::sc;
use crate::actions::visibility::Viewer;
use crate::http::handlers::home;
use crate::http::handlers::launch::{job_summary, target_props};
use crate::models::{Archive, BoxId, BoxRecord, Job, JobKind, LaunchResult, TargetState, User, Work};

/// Which Boxes a list shows. An unknown word is the person's own Boxes, as the page has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Mine,
    Others,
    Deleted,
}

impl View {
    pub fn of(word: Option<&str>) -> Self {
        match word {
            Some("others") => Self::Others,
            Some("deleted") => Self::Deleted,
            _ => Self::Mine,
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

/// The Boxes of a view that the person sees, newest launch first, and the line to show when
/// Sandcastle did not answer. The deleted view lists no Box: its rows are [`deleted`]. With
/// `ask_github` a row's issue state and title are GitHub's live answer.
pub async fn listed(
    viewer: &mut Viewer<'_>,
    view: View,
    herdr: bool,
    ask_github: bool,
) -> laravel::Result<(Vec<BoxRow>, Option<String>)> {
    if view == View::Deleted {
        return Ok((Vec::new(), None));
    }
    let records = BoxRecord::query()
        .filter(if view == View::Mine {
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
            .lists(record.user_id, record.audience(), &record.target()?.repository)
            .await?;
        if access.can_see() {
            seen.push((record, access));
        }
    }

    rows(viewer, seen, herdr, ask_github).await
}

/// The deleted Boxes whose archives the person may read. The person's token is needed only when
/// an archive of someone else exists.
pub async fn deleted(viewer: &mut Viewer<'_>) -> laravel::Result<Vec<(Archive, Access)>> {
    let user: &User = viewer.user;
    let token = match viewer.token().await {
        Ok(token) => Some(token),
        Err(needed) if archives::any_of_others(user).await? => return Err(needed),
        Err(_) => None,
    };

    archives::readable_by(user, token).await
}

/// A Box the person sees, with its launch job and, for a person who reaches it, the pairing links
/// they asked for. A Box they do not see is a `404`.
pub async fn shown(viewer: &mut Viewer<'_>, machine: &str, herdr: bool) -> laravel::Result<ShownBox> {
    let record = viewer.find_box(machine).await?;
    let access = viewer
        .access(record.user_id, record.audience(), &record.target()?.repository)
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
    let (mut rows, _) = rows(viewer, vec![(record, access)], herdr, true).await?;

    Ok(ShownBox {
        row: rows.remove(0),
        pairing,
    })
}

/// The Box's newest launch job: the one its launch log page shows.
pub async fn launch_job(record: &BoxRecord) -> laravel::Result<Option<Job>> {
    Job::query()
        .filter(
            Job::machine.eq(&record.machine)
                & Job::kind.eq(JobKind::Launch)
                & Job::owner.eq(&record.owner)
                & Job::repo.eq(&record.repo),
        )
        .order_by(Job::id.desc())
        .first()
        .await
}

/// The rows of Boxes the person sees, with what Sandcastle says of each Machine, the newest job,
/// and where the issue or pull request stands: on GitHub with `ask_github`, else as stored.
async fn rows(
    viewer: &mut Viewer<'_>,
    seen: Vec<(BoxRecord, Access)>,
    herdr: bool,
    ask_github: bool,
) -> laravel::Result<(Vec<BoxRow>, Option<String>)> {
    if seen.is_empty() {
        return Ok((Vec::new(), None));
    }

    let (machines, error) = match sc::machines().await {
        Ok(machines) => (Some(machines), None),
        Err(_) => (None, Some(SANDCASTLE_SILENT.to_owned())),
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

    let mut boxes = Vec::new();
    for (record, access) in seen {
        let target = record.target()?;
        // Where the issue stands is a detail of the row: GitHub failing to say must not fail
        // the list.
        let issue = match target.number() {
            Some(number) if ask_github => match viewer.token().await {
                Ok(token) => github::issue(token, &target.repository, number).await.unwrap_or(None),
                Err(_) => None,
            },
            _ => None,
        };
        let state = home::state(machines.as_deref(), &record.machine);
        let work = record.work_since_launch();
        boxes.push(BoxRow {
            id: record.box_id(),
            path: format!("{project}/{}", record.machine),
            target: target_props(&target),
            issue_state: match &issue {
                Some(issue) => Some(issue.state),
                None => record.target_state.map(issue_state),
            },
            title: issue.map(|issue| issue.title).or(record.title),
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
                        && job.owner == record.owner
                        && job.repo == record.repo
                })
                .map(|job| job.id),
            last_launch: record.last_launch,
            paired_at: record.paired_at.map(|at| at.to_string()),
            work,
            job: jobs.iter().find(|job| job.machine == record.machine).map(job_summary),
            herdr_link: (herdr && state == "running")
                .then(|| format!("herdr-add://sc/{}/{}", project.trim_start_matches('/'), record.machine)),
            machine: record.machine,
        });
    }

    Ok((boxes, error))
}

fn issue_state(stored: TargetState) -> IssueState {
    match stored {
        TargetState::Open => IssueState::Open,
        TargetState::Closed => IssueState::Closed,
        TargetState::Merged => IssueState::Merged,
    }
}
