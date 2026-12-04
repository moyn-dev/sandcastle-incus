use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::actions::cli::{self, Approval};
use crate::actions::github;
use crate::models::{CliSignIn, SignInState, User};

/// The page where a person approves a CLI sign-in. A stale GitHub token takes the silent trip
/// through GitHub first, so the approval has a fresh one to hand on.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(code): Params<String>,
) -> laravel::Result<Response> {
    github::token(&session, &user)?;
    let sign_in = cli::by_code(&code).await?.or_abort(404)?;

    Ok(page(&sign_in, sign_in.state()).into_response())
}

/// Approves the sign-in: the CLI gets a token, and the person's GitHub token goes with it.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(code): Params<String>,
) -> laravel::Result<Response> {
    approve(&session, &user, &code).await
}

/// Approves as the person simulated GitHub just signed in, so a headless runner completes a CLI
/// sign-in without a browser.
pub async fn approve_as(session: &Session, github_id: u64, code: &str) -> laravel::Result<Response> {
    let user = User::first_where(User::github_id.eq(github_id)).await?.or_abort(403)?;

    approve(session, &user, code).await
}

async fn approve(session: &Session, user: &User, code: &str) -> laravel::Result<Response> {
    let sign_in = cli::by_code(code).await?.or_abort(404)?;

    match cli::approve(session, user, &sign_in).await? {
        Approval::Approved => Ok(page(&sign_in, SignInState::Approved(user.id)).into_response()),
        Approval::Expired => Ok(page(&sign_in, SignInState::Expired).with_status(410).into_response()),
        Approval::Foreign => Err(laravel::abort_with(403, "This sign-in renews another person's token.")),
    }
}

fn page(sign_in: &CliSignIn, state: SignInState) -> Page {
    inertia::render(
        "Cli/Approve",
        props! {
            code => &sign_in.user_code,
            name => &sign_in.name,
            state => state.word(),
        },
    )
}
