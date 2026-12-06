use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::model::update;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::boxes;
use crate::actions::github::GitHubSource;
use crate::actions::jobs;
use crate::actions::pairing::{self, PairingLinks};
use crate::actions::sc::{self, MachineState};
use crate::actions::visibility::Viewer;
use crate::http::handlers::launch::target_props;
use crate::models::{JobKind, User};

/// A Box's pairing page, for a person who reaches the Box: the links they asked for, while they
/// are valid, and the button for new ones.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Page> {
    let record = Viewer::new(GitHubSource::Session(&session), &user)
        .find_reachable_box(&machine)
        .await?;
    let links = pairing::kept_asked(&record.machine, user.id).await?;

    Ok(inertia::render(
        "Boxes/Pairing",
        props! {
            r#box => json!({
                "machine": record.machine,
                "target": target_props(&record.target()?),
                "title": record.title,
            }),
            links => links.map(|links| json!({
                "pairing_url": links.pairing_url,
                "app_link": links.app_link,
                "minutes_left": links.minutes_left(),
            })),
        },
    ))
}

/// Asks a running Box for a new pairing link, for a person who reaches the Box. The link is kept for
/// that person alone, encrypted, until it ends, and never written to a log.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Response> {
    let mut record = Viewer::new(GitHubSource::Session(&session), &user)
        .find_reachable_box(&machine)
        .await?;
    let name = record.name()?;
    let back = format!("/boxes/{}/pairing", record.machine);
    let refuse = |message: String| Ok(Redirect::to(&back).with("status", message).into_response());

    if let Some(job) = jobs::unfinished(&record.machine).await? {
        let kind = match job.kind {
            JobKind::Launch => "launch",
            _ => "job",
        };
        return refuse(format!(
            "{} has an unfinished {kind}. Ask for a pairing link when it has ended.",
            record.machine
        ));
    }
    let listed = match sc::machines().await {
        Ok(machines) => machines.into_iter().find(|listed| listed.name == record.machine),
        Err(_) => return refuse("Sandcastle did not answer, so no pairing link was asked for. Try again.".to_owned()),
    };
    let Some(listed) = listed.filter(|listed| listed.state == MachineState::Running) else {
        return refuse(format!(
            "{} is not running. Launch it again to start it.",
            record.machine
        ));
    };

    // Neither the output nor an error of the command leaves this function: both may hold the
    // link's token.
    let links = match sc::pair(&name)?.run().await {
        // `box.sh pair` prints the router's line when the Box's router answers. A Box whose
        // files are older prints none and keeps the private address, which always answers.
        Ok(result) if result.successful() => {
            let router_ready = result.output().lines().any(|line| line == boxes::ROUTER_READY);
            PairingLinks::find(
                None,
                result.output().lines(),
                boxes::t3_origin(&listed, router_ready).as_deref(),
            )
        }
        _ => None,
    };
    let Some(links) = links else {
        return refuse(format!(
            "{} gave no pairing link. Try again; if it fails again, launch the Box again.",
            record.machine
        ));
    };

    pairing::keep_asked(&record.machine, user.id, &links).await?;
    update!(record {
        paired_at: laravel::now()
    })
    .await?;

    Ok(Redirect::to(&back).status(303).into_response())
}
