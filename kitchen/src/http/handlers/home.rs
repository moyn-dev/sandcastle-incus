use laravel::auth::Auth;
use laravel::config::Section;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde::Serialize;

use crate::actions::archives;
use crate::actions::box_list::{self, BoxRow, States, View};
use crate::actions::dashboard::{self, Attention};
use crate::actions::github::GitHubSource;
use crate::actions::others_counts::{self, Others};
use crate::actions::sc::{self, Machine, MachineState};
use crate::actions::visibility::Viewer;
use crate::config::github::GitHub;
use crate::config::herdr::Herdr;
use crate::http::handlers::archives::summary;
use crate::models::User;

#[laravel::query]
pub struct DashboardQuery {
    pub view: Option<String>,
}

/// How many Boxes each of the Dashboard's views holds. Others' Boxes and deleted ones are counted
/// only with a GitHub token at hand, since the Dashboard never sends a person through GitHub to
/// count. They are `None` while no count younger than five minutes is stored.
#[derive(Debug, Serialize)]
pub struct Counts {
    pub active: usize,
    pub mine: usize,
    pub others: Option<usize>,
    pub deleted: Option<usize>,
}

/// The Dashboard for a signed-in person (#428): their Boxes in the view of `?view=`, their active
/// Boxes without one. A guest sees how to sign in.
#[laravel::auth::page(login)]
pub async fn show(
    auth: Auth<User>,
    session: Session,
    github: Section<GitHub>,
    herdr: Section<Herdr>,
    Query(query): Query<DashboardQuery>,
    request: Request,
) -> laravel::Result<Page> {
    let Some(user) = auth.user().await? else {
        return Ok(inertia::render(
            "Home",
            props! {
                version => crate::build::VERSION,
                org => github.org.clone(),
                simulated => github.simulate_token.is_some(),
            },
        ));
    };

    let attention = {
        let (session, user) = (session.clone(), user.clone());
        inertia::lazy(async move || -> laravel::Result<Attention> {
            dashboard::attention(&mut Viewer::new(GitHubSource::Session(&session), &user)).await
        })
    };
    // The page reloads `attention` alone every 15 seconds: that lists no Box and counts nothing.
    if request.header("x-inertia-partial-component") == Some("Dashboard")
        && request.header("x-inertia-partial-data") == Some("attention")
    {
        return Ok(inertia::render("Dashboard", props! { attention => attention }));
    }

    let view = query.view.as_deref().map_or(View::Active, |word| View::of(Some(word)));
    // The states are those `sc ls` last gave: the page waits for no Sandcastle.
    let kept = sc::kept().await?;
    let states = States::Kept(&kept);
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    let (mine, mine_error) = box_list::listed(&mut viewer, View::Mine, herdr.links, false, states).await?;
    let mut counts = Counts {
        active: mine.iter().filter(|row| row.active()).count(),
        mine: mine.len(),
        others: None,
        deleted: None,
    };
    let (boxes, sandcastle_error): (Vec<BoxRow>, _) = match view {
        View::Active => (mine.into_iter().filter(BoxRow::active).collect(), mine_error),
        View::Mine => (mine, mine_error),
        View::Others => box_list::listed(&mut viewer, View::Others, herdr.links, false, states).await?,
        View::Deleted => (Vec::new(), None),
    };
    let mut archives = Vec::new();
    if view == View::Deleted {
        for (archive, access) in box_list::deleted(&mut viewer).await? {
            archives.push(summary(&archive, access).await?);
        }
    }
    // Others' Boxes and archives are the numbers a count behind the page stored
    // (`others_counts`), so the page waits for no GitHub. A view that lists them counts its rows.
    let others = others_counts::of(GitHubSource::Session(&session), &user).await?;
    let listed = viewer.github_error().is_none();
    let (stored_others, stored_deleted, counted_at) = match others {
        Others::Known(others) => (
            Some(others.boxes),
            Some(own_deleted(&user).await? + others.deleted),
            Some(others.at),
        ),
        Others::NoToken | Others::NotKnown => (None, None, None),
    };
    if others != Others::NoToken {
        counts.others = match view {
            View::Others => listed.then_some(boxes.len()),
            _ => stored_others,
        };
        counts.deleted = match view {
            View::Deleted => listed.then_some(archives.len()),
            _ => stored_deleted,
        };
    }

    Ok(inertia::render(
        "Dashboard",
        props! {
            view => view,
            counts => counts,
            // When others' Boxes and archives were counted, for the age the page shows beside
            // the counts.
            counts_as_of => counted_at,
            boxes => boxes,
            archives => archives,
            sandcastle_error => sandcastle_error,
            // When Sandcastle gave the states. The page shows their age once they are old, by its
            // own clock, so a page whose list is not reloaded still ages them.
            states_as_of => kept.observed_at,
            // `sc ls` is asked behind the page: it reloads the rows once soon.
            states_refreshing => kept.due(),
            github_error => viewer.github_error(),
            herdr => herdr.links,
            attention => attention,
        },
    ))
}

async fn own_deleted(user: &User) -> laravel::Result<usize> {
    Ok(archives::deleted()
        .await?
        .iter()
        .filter(|archive| archive.user_id == user.id)
        .count())
}

pub fn state(machines: Option<&[Machine]>, name: &str) -> &'static str {
    let Some(machines) = machines else {
        return "unknown";
    };
    match machines.iter().find(|machine| machine.name == name) {
        Some(machine) if machine.state == MachineState::Running => "running",
        Some(_) => "stopped",
        None => "absent",
    }
}
