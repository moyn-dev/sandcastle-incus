use laravel::auth::Auth;
use laravel::config::Section;
use laravel::inertia::{self, props};
use laravel::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use subtle::ConstantTimeEq;

use crate::actions::github_app::{self, EVENTS};
use crate::config::github::GitHub;
use crate::models::User;

const SESSION_KEY: &str = "github_app.setup";

/// How far this browser is with the setup. The setup link opens it, GitHub's answer must carry
/// the state the page was given, and the browser that created the App is shown what comes next.
#[derive(Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
enum Pass {
    Open,
    Awaiting { state: String },
    Created,
}

#[laravel::query]
pub struct Link {
    token: Option<String>,
    /// A Kitchen admin asks to put a new App in the place of the stored one.
    replace: Option<bool>,
}

#[laravel::query]
pub struct Created {
    code: Option<String>,
    state: Option<String>,
}

fn refused() -> laravel::Error {
    laravel::abort_with(
        403,
        "This setup link does not work. A link works once, for a day, and only until the Kitchen has its GitHub App. \
         `sc-adm kitchen deploy` prints a new one. Afterwards the setup is for Kitchen admins.",
    )
}

async fn is_admin(auth: &Auth<User>) -> laravel::Result<bool> {
    Ok(auth.user().await?.is_some_and(|user| user.is_kitchen_admin()))
}

/// The setup page. The link's token is taken once and traded for a mark in the session, so the
/// address the browser shows, and tells GitHub in `Referer`, holds no token.
pub async fn show(
    auth: Auth<User>,
    session: Session,
    github: Section<GitHub>,
    Query(link): Query<Link>,
) -> laravel::Result<Response> {
    let app = github_app::stored().await?;
    if let Some(token) = link.token {
        if app.is_some() || !github_app::redeem_setup_link(&token).await? {
            return Err(refused());
        }
        // A session someone else planted in this browser must not come away with the pass.
        session.regenerate()?;
        session.put(SESSION_KEY, Pass::Open);
        return Ok(Redirect::to("/setup/github-app").into_response());
    }

    let admin = is_admin(&auth).await?;
    let pass: Option<Pass> = session.get(SESSION_KEY);
    let replace = admin && link.replace == Some(true);
    if let (Some(app), Some(Pass::Created), false) = (&app, &pass, replace) {
        let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();
        return Ok(inertia::render(
            "GitHubApp/Setup",
            props! {
                step => "created",
                app => json!({ "name": app.name, "slug": app.slug, "html_url": app.html_url }),
                install_url => format!("{web}/apps/{}/installations/new", app.slug),
                org => github.org.clone(),
            },
        )
        .into_response());
    }
    // Once an App exists the link's mark is worth nothing: the setup is for Kitchen admins.
    let allowed = admin || (app.is_none() && pass.is_some());
    if !allowed {
        session.forget(SESSION_KEY);
        return Err(refused());
    }

    // A second tab or a reload keeps the state, so the form of the first still finishes.
    let state = match pass {
        Some(Pass::Awaiting { state }) => state,
        _ => laravel::str::random(40),
    };
    session.put(SESSION_KEY, Pass::Awaiting { state: state.clone() });

    Ok(inertia::render(
        "GitHubApp/Setup",
        props! {
            step => "offer",
            action => github_app::creation_url(&state),
            manifest => github_app::manifest().to_string(),
            org => github.org.clone(),
            permissions => github_app::permissions().into_iter().map(|(name, level)| json!({ "name": name, "level": level })).collect::<Vec<_>>(),
            events => EVENTS,
            webhook_url => github_app::webhook_url(),
            replaces => app.map(|app| app.name),
        },
    )
    .into_response())
}

/// GitHub sends the operator back here with a code for the App it created.
pub async fn callback(auth: Auth<User>, session: Session, Query(created): Query<Created>) -> laravel::Result<Response> {
    let pass: Option<Pass> = session.pull(SESSION_KEY);
    let Some(Pass::Awaiting { state }) = pass else {
        return Err(refused());
    };
    let matches = created
        .state
        .as_deref()
        .is_some_and(|sent| bool::from(sent.as_bytes().ct_eq(state.as_bytes())));
    let Some(code) = created.code.filter(|_| matches) else {
        return Err(refused());
    };
    if github_app::stored().await?.is_some() && !is_admin(&auth).await? {
        return Err(refused());
    }

    Ok(match github_app::convert(&code).await? {
        Ok(app) => {
            session.put(SESSION_KEY, Pass::Created);
            Redirect::to("/setup/github-app")
                .with("status", format!("The GitHub App {} is set up.", app.name))
                .into_response()
        }
        Err(refusal) => {
            session.put(SESSION_KEY, Pass::Open);
            Redirect::to("/setup/github-app")
                .with("status", format!("{refusal} Try again."))
                .into_response()
        }
    })
}
