use laravel::auth::Auth;
use laravel::config::Section;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::actions::box_list::View;
use crate::actions::boxes::Access;
use crate::actions::cards::{self, Origin, Panels, Samples, T3Allowed};
use crate::actions::github::GitHubSource;
use crate::actions::membership;
use crate::actions::others_counts::{self, Listed, Others};
use crate::actions::reach::{self, Reach, TokenFrom};
use crate::actions::sc::{Machine, MachineState};
use crate::actions::visibility::Viewer;
use crate::config::github::GitHub;
use crate::config::herdr::Herdr;
use crate::models::User;

/// How long the Others view's first response waits for GitHub's answer about the membership:
/// the stream's ask limit.
const MEMBERSHIP_LIMIT_SECONDS: i64 = 10;

/// The header of a reload the page sends while it has no stream (`useDashboardStream`'s
/// fallback): no stream brings that page the T3 part either.
pub const FALLBACK_HEADER: &str = "x-dashboard-fallback";

#[laravel::query]
pub struct DashboardQuery {
    pub view: Option<String>,
}

/// The Dashboard for a signed-in person (#428): their Boxes in the view of `?view=`, their active
/// Boxes without one, each card complete (#567). A guest sees how to sign in. The page then
/// opens its stream (`dashboard_streams`), which sends what changes.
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

    let view = query.view.as_deref().map_or(View::Active, |word| View::of(Some(word)));
    let mut viewer = Viewer::new(GitHubSource::Session(&session), &user);
    // On the person's own views the T3 part waits for no GitHub: it is in the first response
    // when the membership settles from what is stored, else the stream's first frame brings it.
    // The Others view has no stream, so its first response asks the membership as each card's
    // `/t3` did before (#567), and so does the fallback's reload of a page whose stream failed;
    // the Deleted view shows no T3 part.
    let t3 = if membership::served_from_store(&user) {
        T3Allowed::Yes
    } else if view == View::Others || request.header(FALLBACK_HEADER).is_some() {
        let asked = reach::membership(&user, TokenFrom::Request(GitHubSource::Session(&session)));
        match laravel::task::timeout(MEMBERSHIP_LIMIT_SECONDS.seconds(), asked).await {
            Ok(Reach::Yes) => T3Allowed::Yes,
            _ => T3Allowed::No,
        }
    } else {
        T3Allowed::Unsettled
    };
    // Others' Boxes and archives are the numbers a count behind the page stored, so the page
    // waits for no GitHub.
    let others = others_counts::of(GitHubSource::Session(&session), &user).await?;
    let decision = cards::decide(&mut viewer, view, t3, others).await?;
    // The states are those `sc ls` last gave: the page waits for no Sandcastle.
    let mut samples = Samples::of_page(&user);
    let frame = cards::frame(&user, &decision, herdr.links, Origin::Page, &mut samples).await?;
    samples.keep_for_page(&user);
    // A view that lists others' Boxes or archives with every row answered live stores the
    // number it found, so the next count behind does not bring back an older one.
    if others != Others::NoToken && decision.github_error.is_none() {
        let found = match view {
            View::Others => Some(Listed::Boxes(frame.cards.len())),
            View::Deleted => Some(Listed::Deleted(
                decision
                    .archives
                    .iter()
                    .filter(|(_, access)| *access != Access::Launcher)
                    .count(),
            )),
            View::Active | View::Mine => None,
        };
        if let Some(found) = found {
            others_counts::listed(&user, found).await?;
        }
    }
    let Panels {
        counts,
        counts_as_of,
        running_jobs,
        own_running_jobs,
        attention,
        archives,
        banners,
        ..
    } = frame.panels;

    Ok(inertia::render(
        "Dashboard",
        props! {
            view => view,
            protocol => frame.protocol,
            version => frame.version,
            now => frame.now,
            // Decided with this request's own answers: the page shows what it holds for as long
            // after this as after a frame of its stream.
            authorized_at => frame.authorized_at,
            counts => counts,
            // When others' Boxes and archives were counted, for the age the page shows beside
            // the counts.
            counts_as_of => counts_as_of,
            boxes => frame.cards,
            archives => archives,
            sandcastle_error => banners.sandcastle_error,
            // When Sandcastle gave the states. The page shows their age once they are old, by its
            // own clock, so a page whose list is not reloaded still ages them.
            states_as_of => banners.states_as_of,
            // `sc ls` is asked behind the page: the stream brings its answer.
            states_refreshing => frame.states_refreshing,
            github_error => banners.github_error,
            herdr => herdr.links,
            attention => attention,
            // The shared prop's count, as the frame has it, so the stream keeps it current.
            running_jobs => running_jobs,
            // The stream follows the person's own jobs alone: the page keeps others' from here.
            own_running_jobs => own_running_jobs,
        },
    ))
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
