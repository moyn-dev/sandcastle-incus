use laravel::auth::{Auth, Authenticated};
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::actions::github::{self, RateLimited};
use crate::actions::membership;
use crate::actions::workstation_sign_ups::{self, Approval, MAX_WORKSTATIONS};
use crate::actions::workstations::Access;
use crate::http::handlers::github_sign_in;
use crate::models::{User, WorkstationSignUp};

#[laravel::input]
pub struct Typed {
    code: Option<String>,
    name: Option<String>,
    access: Option<String>,
    confirm: Option<String>,
}

/// Where a person types the code a machine's sign-up shows (ADR-0008, decision 3). No link fills
/// the code in: a Workstation drives the person's Boxes, so it must not be one click away from a
/// link someone else sent. A stale GitHub token takes the silent trip first, so the approval can
/// ask GitHub about the membership with a fresh one.
pub async fn show(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Response> {
    github::token(&session, &user)?;

    Ok(form(None).into_response())
}

/// The typed code shows its sign-up; the confirmed form, with a name and an access, approves it.
/// Typing a code is limited to 10 tries a minute per browser session.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    auth: Auth<User>,
    session: Session,
    request: Request,
) -> laravel::Result<Response> {
    let session_key: String = Sha256::digest(session.id())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    rate_limit::attempt(&format!("workstation-approvals:{session_key}"), Limit::per_minute(10)).await??;

    let typed = request.parse::<Typed>().ok();
    let field = |pick: fn(&Typed) -> &Option<String>| typed.as_ref().and_then(|typed| pick(typed).clone());
    let code = field(|typed| &typed.code).unwrap_or_default();
    let Some(sign_up) = workstation_sign_ups::pending_by_code(&code).await? else {
        let error = "No sign-up waits with this code. Type the code the machine shows, or start again there.";
        return Ok(form(Some(error)).with_status(404).into_response());
    };
    if field(|typed| &typed.confirm).is_none() {
        return Ok(confirm(&sign_up, None).into_response());
    }
    let Some(access) = field(|typed| &typed.access).and_then(|word| serde_json::from_value::<Access>(json!(word)).ok())
    else {
        return Ok(confirm(&sign_up, Some("Choose one of the access levels."))
            .with_status(422)
            .into_response());
    };
    let name = field(|typed| &typed.name).unwrap_or_default();

    let token = github::token(&session, &user)?;
    match membership::refusal(&user.login, &token).await {
        Ok(None) => membership::confirmed(&user).await,
        Ok(Some(reason)) => return github_sign_in::refused(&auth, user.login.clone(), reason).await,
        Err(error) => {
            let Some(limited) = error.downcast_ref::<RateLimited>().copied() else {
                return Err(error);
            };
            return Ok(github_sign_in::rate_limited(&limited));
        }
    }

    Ok(
        match workstation_sign_ups::approve(&user, &sign_up, &name, access).await? {
            Approval::Approved => approved(&sign_up, &name, access).into_response(),
            Approval::Gone => expired().with_status(410).into_response(),
            Approval::TooMany => confirm(
                &sign_up,
                Some(&format!(
                    "You have {MAX_WORKSTATIONS} Workstations. Remove one in Settings before you add another."
                )),
            )
            .with_status(409)
            .into_response(),
        },
    )
}

fn render(state: &str, sign_up: Value, workstation: Value, error: Option<&str>) -> Page {
    let access_levels: Vec<&str> = Access::ALL.iter().map(|access| access.as_flag()).collect();
    inertia::render(
        "Workstations/Approve",
        props! {
            state => state,
            sign_up => sign_up,
            workstation => workstation,
            access_levels => access_levels,
            error => error,
        },
    )
}

fn form(error: Option<&str>) -> Page {
    render("enter_code", Value::Null, Value::Null, error)
}

/// The sign-up's labels are the machine's own words: the page shows them as text, never as
/// markup, and never as a heading.
fn confirm(sign_up: &WorkstationSignUp, error: Option<&str>) -> Page {
    render(
        "confirm",
        json!({
            "code": sign_up.user_code,
            "hostname": sign_up.hostname,
            "t3_version": sign_up.t3_version,
            "source_ip": sign_up.source_ip,
            "started_at": sign_up.created_at,
        }),
        Value::Null,
        error,
    )
}

fn approved(sign_up: &WorkstationSignUp, name: &str, access: Access) -> Page {
    render(
        "approved",
        Value::Null,
        json!({ "name": workstation_sign_ups::named(sign_up, name), "access": access }),
        None,
    )
}

fn expired() -> Page {
    render("expired", Value::Null, Value::Null, None)
}
