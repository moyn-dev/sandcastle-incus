use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::json;

use crate::actions::github::GitHubSource;
use crate::actions::pairing;
use crate::actions::visibility::Viewer;
use crate::http::handlers::launch::target_props;
use crate::models::User;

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
    let record = Viewer::new(GitHubSource::Session(&session), &user)
        .find_reachable_box(&machine)
        .await?;
    let machine = record.machine.clone();
    let back = Redirect::to(format!("/boxes/{machine}/pairing"));

    Ok(match pairing::ask(record, &user).await? {
        Ok(_) => back.status(303).into_response(),
        Err(refusal) => back.with("status", refusal.message(&machine)).into_response(),
    })
}
