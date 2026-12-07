use laravel::auth::Authenticated;
use laravel::head::{self, Head};
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::actions::github;
use crate::actions::sc::{self, MachineState};
use crate::http::handlers::launch::target_props;
use crate::models::{BoxPolicy, BoxRecord, User};

/// The terminal page of a Box: a shell in the browser, for the Box's launcher and anyone who can
/// write to the Box's repository. The page opens `terminal_socket`; a Box that is not running gets the reason.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Page> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(&machine))
        .await?
        .or_abort(404)?;
    let token = github::token(&session, &user)?;
    user.authorize(BoxPolicy::reach, (&record, &token)).await?;

    let state = match sc::machines().await {
        Ok(machines) => match machines.iter().find(|listed| listed.name == record.machine) {
            Some(listed) if listed.state == MachineState::Running => "running",
            Some(_) => "stopped",
            None => "absent",
        },
        Err(_) => "unknown",
    };

    // The window is the Box's: its name is what a person looks for among their tabs.
    head::merge(Head::new().title(&record.machine));

    Ok(inertia::render(
        "Boxes/Terminal",
        props! {
            machine => &record.machine,
            target => target_props(&record.target()?),
            state => state,
            socket => format!("/boxes/{}/terminal/socket", record.machine),
        },
    ))
}
