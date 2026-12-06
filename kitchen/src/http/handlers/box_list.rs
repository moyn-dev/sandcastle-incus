use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::archives;
use crate::actions::github::{self, GitHubSource};
use crate::actions::sc;
use crate::actions::visibility::Viewer;
use crate::config::herdr::Herdr;
use crate::http::handlers::archives::summary;
use crate::http::handlers::home;
use crate::http::handlers::launch::{job_summary, target_props};
use crate::models::{BoxRecord, Job, User};

#[laravel::query]
pub struct BoxListQuery {
    view: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Mine,
    Others,
    Deleted,
}

impl View {
    fn of(word: Option<&str>) -> Self {
        match word {
            Some("others") => Self::Others,
            Some("deleted") => Self::Deleted,
            _ => Self::Mine,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Mine => "mine",
            Self::Others => "others",
            Self::Deleted => "deleted",
        }
    }
}

/// The Box list: the person's Boxes, other people's Boxes in repositories the person can read,
/// or deleted Boxes. A row says whether the person reaches the Box (`reach`): only then the page
/// offers its terminal and a pairing link. A person's own rows need no GitHub, so their token is asked for only when
/// a row of someone else is in the view.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Query(query): Query<BoxListQuery>,
    herdr: Section<Herdr>,
) -> laravel::Result<Page> {
    let view = View::of(query.view.as_deref());
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);

    let (boxes, sandcastle_error) = match view {
        View::Mine | View::Others => listed(&mut viewer, view, herdr.links).await?,
        View::Deleted => (Vec::new(), None),
    };

    let mut deleted = Vec::new();
    if view == View::Deleted {
        let token = match viewer.token().await {
            Ok(token) => Some(token),
            Err(needed) if archives::any_of_others(&user).await? => return Err(needed),
            Err(_) => None,
        };
        for (archive, access) in archives::readable_by(&user, token).await? {
            deleted.push(summary(&archive, access).await?);
        }
    }

    Ok(inertia::render(
        "Boxes/Index",
        props! {
            view => view.word(),
            boxes => boxes,
            archives => deleted,
            sandcastle_error => sandcastle_error,
            github_error => viewer.github_error(),
            herdr => herdr.links,
        },
    ))
}

/// The Boxes of a view that the person sees, newest launch first, with what Sandcastle says of
/// each Machine, the newest job, and where the issue or pull request stands on GitHub: asked
/// live when the person's token is at hand, else as the App's webhooks last said.
async fn listed(viewer: &mut Viewer<'_>, view: View, herdr: bool) -> laravel::Result<(Vec<Value>, Option<String>)> {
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
        let access = viewer.lists(record.user_id, &record.target()?.repository).await?;
        if access.can_see() {
            seen.push((record, access));
        }
    }
    if seen.is_empty() {
        return Ok((Vec::new(), None));
    }

    let (machines, error) = match sc::machines().await {
        Ok(machines) => (Some(machines), None),
        Err(_) => (
            None,
            Some("Sandcastle did not answer, so the states of the Boxes are unknown.".to_owned()),
        ),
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
    for (record, access) in &seen {
        let target = record.target()?;
        // Where the issue stands is a detail of the row: GitHub failing to say must not fail
        // the list.
        let issue = match (target.number(), viewer.token().await) {
            (Some(number), Ok(token)) => github::issue(token, &target.repository, number).await.unwrap_or(None),
            _ => None,
        };
        let state = home::state(machines.as_deref(), &record.machine);
        boxes.push(json!({
            "machine": record.machine,
            "path": format!("{project}/{}", record.machine),
            "target": target_props(&target),
            "title": issue.as_ref().map(|issue| issue.title.clone()).or_else(|| record.title.clone()),
            "issue_state": match &issue {
                Some(issue) => json!(issue.state),
                None => json!(record.target_state),
            },
            "launcher": launchers.iter().find(|user| user.id == record.user_id).map(|user| user.login.clone()),
            "mine": record.user_id == viewer.user.id,
            "reach": access.can_reach(),
            "state": state,
            "launched_at": record.launched_at.to_string(),
            "last_launch": record.last_launch,
            "paired_at": record.paired_at.map(|at| at.to_string()),
            "work": record.work_since_launch(),
            "job": jobs.iter().find(|job| job.machine == record.machine).map(job_summary),
            "herdr_link": (herdr && state == "running")
                .then(|| format!("herdr-add://sc/{}/{}", project.trim_start_matches('/'), record.machine)),
        }));
    }

    Ok((boxes, error))
}
