use laravel::auth::Auth;
use laravel::auth::social::{self, Provider, Token};
use laravel::http::Method;
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::github::{self, Person};
use crate::actions::sign_in::{SignIn, sign_in};
use crate::config::github::GitHub;
use crate::http::handlers::home;
use crate::models::User;

/// Sends the person to GitHub to authorize the Kitchen's GitHub App. A GitHub App asks for no
/// scopes: its permissions are set on the App.
pub async fn redirect() -> laravel::Result<Redirect> {
    social::redirect(Provider::GITHUB)
}

/// GitHub sends the person back here. The framework checks the state against this session's
/// pending sign-in, once.
pub async fn callback(auth: Auth<User>, session: Session) -> laravel::Result<Response> {
    let profile = match social::user(Provider::GITHUB).await {
        Ok(profile) => profile,
        Err(social::Error::Denied) => {
            return Ok(redirect!(home::show)
                .with("status", "You cancelled the sign-in at GitHub.")
                .into_response());
        }
        Err(error) => return Err(error.into()),
    };

    finish(auth, session, &Person::from_social(&profile)?, profile.token).await
}

/// Signs the person in, or shows why they may not. The GitHub and the simulated sign-in end
/// here alike.
pub async fn finish(auth: Auth<User>, session: Session, person: &Person, token: Token) -> laravel::Result<Response> {
    let user = match sign_in(person, &token).await? {
        SignIn::SignedIn(user) => user,
        SignIn::Refused(refusal) => {
            // A refusal on a silent re-authorization means the person left the organization.
            auth.logout().await?;
            let org = laravel::config().section::<GitHub>().org.clone();
            let page = inertia::render(
                "SignInRefused",
                props! { login => refusal.login, org => org, reason => refusal.reason },
            );
            return Ok((StatusCode::FORBIDDEN, page).into_response());
        }
    };

    auth.login(&user).await?;
    github::remember_token(&session, &user, token)?;

    Ok(Redirect::intended(home::show, ()).into_response())
}

/// How a browser that needs the person's GitHub token gets one: back through GitHub, then to the
/// page it asked for. Simulated GitHub has nowhere to send it, so it asks the person to sign in.
pub fn reauthorize(request: &Request) -> Option<Response> {
    if request.wants_json() {
        return None;
    }
    let session = request.session().ok()?;
    github::forget_token(session);
    if *request.method() == Method::GET {
        // The key `Redirect::intended` reads, as the framework's `Authenticate` sets it.
        session.put("url.intended", request.full_url());
    }

    if laravel::config().section::<GitHub>().simulate_token.is_some() {
        return Some(
            Redirect::to("/")
                .with("status", "Sign in again to continue.")
                .into_response(),
        );
    }

    Some(redirect!(redirect).into_response())
}
