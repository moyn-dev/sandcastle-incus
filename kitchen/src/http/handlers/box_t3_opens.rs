use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::{pairing, reach};
use crate::models::User;

/// "Open in T3" (#424): a new two-minute pairing link for a person who reaches the Box, and a
/// redirect to it, so their new tab opens T3 already paired. The token is in the redirect's
/// fragment alone: nothing keeps the link, logs it or shows it. A Box that gives no link sends the
/// person to the Box list with the reason.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(machine): Params<String>,
) -> laravel::Result<Response> {
    let record = reach::find_box(GitHubSource::Session(&session), &user, &machine).await?;
    let machine = record.machine.clone();

    Ok(match pairing::open(record, &user).await? {
        Ok(links) => (
            [("Cache-Control", "private, no-store")],
            Redirect::to(links.pairing_url),
        )
            .into_response(),
        Err(refusal) => Redirect::to("/boxes")
            .with("status", refusal.message(&machine))
            .into_response(),
    })
}
