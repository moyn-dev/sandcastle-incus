use laravel::auth::{Auth, Authenticated};
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::cli::{self, Approval};
use crate::actions::github;
use crate::http::handlers::github_sign_in;
use crate::models::{CliSignIn, SignInState, User};

#[laravel::input]
pub struct TypedCode {
    code: Option<String>,
}

#[laravel::query]
pub struct LinkedCode {
    code: Option<String>,
}

/// The form where a person types the code their terminal shows, or checks the one `sc`'s link
/// carries (`?code=`). The link only fills the field: nothing is approved before the person
/// presses Approve. A stale GitHub token takes the silent trip through GitHub first, so the
/// approval has a fresh one to hand on.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Query(linked): Query<LinkedCode>,
) -> laravel::Result<Response> {
    github::token(&session, &user)?;

    let code = linked.code.as_deref().and_then(cli::normalized);
    Ok(form(code.as_deref(), None).into_response())
}

/// Approves the sign-in with the typed code: the CLI gets a token, and the person's GitHub token
/// goes with it.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    auth: Auth<User>,
    session: Session,
    request: Request,
) -> laravel::Result<Response> {
    let code = request
        .parse::<TypedCode>()
        .ok()
        .and_then(|input| input.code)
        .unwrap_or_default();

    approve(&auth, &session, &user, &code).await
}

/// Approves as the person simulated GitHub just signed in, so a headless runner completes a CLI
/// sign-in without a browser.
pub async fn approve_as(auth: &Auth<User>, session: &Session, github_id: u64, code: &str) -> laravel::Result<Response> {
    let user = User::first_where(User::github_id.eq(github_id)).await?.or_abort(403)?;

    approve(auth, session, &user, code).await
}

async fn approve(auth: &Auth<User>, session: &Session, user: &User, code: &str) -> laravel::Result<Response> {
    let Some(sign_in) = cli::by_code(code).await? else {
        let error = "No sign-in waits with this code. Type the code your terminal shows, or start again there.";
        return Ok(form(None, Some(error)).with_status(404).into_response());
    };

    match cli::approve(session, user, &sign_in).await? {
        Approval::Approved => Ok(page(&sign_in, SignInState::Approved(user.id)).into_response()),
        Approval::Expired => Ok(page(&sign_in, SignInState::Expired).with_status(410).into_response()),
        Approval::Foreign => Err(laravel::abort_with(403, "This sign-in renews another person's token.")),
        Approval::NotMember { reason } => github_sign_in::refused(auth, user.login.clone(), reason).await,
        Approval::RateLimited(limited) => Ok(github_sign_in::rate_limited(&limited)),
    }
}

fn form(code: Option<&str>, error: Option<&str>) -> Page {
    inertia::render(
        "Cli/Approve",
        props! {
            state => "enter_code",
            sign_in => Value::Null,
            code => code,
            error => error,
        },
    )
}

fn page(sign_in: &CliSignIn, state: SignInState) -> Page {
    inertia::render(
        "Cli/Approve",
        props! {
            state => state.word(),
            sign_in => json!({ "name": sign_in.name, "started_at": sign_in.created_at }),
            code => Value::Null,
            error => Value::Null,
        },
    )
}
