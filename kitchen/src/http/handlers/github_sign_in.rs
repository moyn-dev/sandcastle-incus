use laravel::auth::Auth;
use laravel::auth::social::{self, Provider, Token};
use laravel::config::Section;
use laravel::http::Method;
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::github::{self, Person, RateLimited};
use crate::actions::github_app::{self, SignInClient};
use crate::actions::sign_in::{SignIn, sign_in};
use crate::config::github::GitHub;
use crate::http::handlers::home;
use crate::models::User;

/// Sends the person to GitHub to authorize the Kitchen's GitHub App. A GitHub App asks for no
/// scopes: its permissions are set on the App. A client ID and secret given at deploy go through
/// the framework's social login; the Kitchen's stored App goes through the same steps here.
pub async fn redirect(session: Session, github: Section<GitHub>) -> laravel::Result<Response> {
    Ok(match github_app::sign_in_client().await? {
        SignInClient::Configured => social::redirect(Provider::GITHUB)?.into_response(),
        SignInClient::Stored(app) => inertia::location(github_app::redirect_url(&session, &app))?.into_response(),
        SignInClient::Missing => Redirect::to("/")
            .with(
                "status",
                if github.simulate_token.as_deref().is_some_and(|token| !token.is_empty()) {
                    "This Kitchen runs with simulated GitHub and has no GitHub App to sign in with."
                } else {
                    "This Kitchen has no GitHub App yet. Its operator sets one up with the link that `sc-adm kitchen deploy` prints."
                },
            )
            .into_response(),
    })
}

/// GitHub sends the person back here. The state is checked against this session's pending
/// sign-in, once.
pub async fn callback(
    auth: Auth<User>,
    session: Session,
    Query(answer): Query<github_app::Callback>,
) -> laravel::Result<Response> {
    let signed_in = match github_app::sign_in_client().await? {
        SignInClient::Stored(app) => github_app::user(&session, &app, answer).await,
        SignInClient::Configured | SignInClient::Missing => match social::user(Provider::GITHUB).await {
            Ok(profile) => Ok((Person::from_social(&profile)?, profile.token)),
            Err(error) => Err(error),
        },
    };
    let (person, token) = match signed_in {
        Ok(signed_in) => signed_in,
        Err(social::Error::Denied) => {
            return Ok(redirect!(home::show)
                .with("status", "You cancelled the sign-in at GitHub.")
                .into_response());
        }
        Err(error) => return Err(error.into()),
    };

    finish(auth, session, &person, token).await
}

/// Signs the person in, or shows why they may not. The GitHub and the simulated sign-in end
/// here alike.
pub async fn finish(auth: Auth<User>, session: Session, person: &Person, token: Token) -> laravel::Result<Response> {
    let user = match sign_in(person, &token).await {
        Ok(SignIn::SignedIn(user)) => user,
        Ok(SignIn::Refused(refusal)) => return refused(&auth, refusal.login, refusal.reason).await,
        Err(error) => {
            return match error.downcast_ref::<RateLimited>() {
                Some(limited) => Ok(rate_limited(limited)),
                None => Err(error),
            };
        }
    };

    auth.login(&user).await?;
    github::remember_token(&session, &user, token)?;

    Ok(Redirect::intended(home::show, ()).into_response())
}

/// Signs the browser out and shows why the person may not use the Kitchen. A refusal on a silent
/// re-authorization, or at the approval of a CLI sign-in, means the person left the organization.
pub async fn refused(auth: &Auth<User>, login: String, reason: String) -> laravel::Result<Response> {
    auth.logout().await?;
    let org = laravel::config().section::<GitHub>().org.clone();
    let page = inertia::render("SignInRefused", props! { login => login, org => org, reason => reason });

    Ok((StatusCode::FORBIDDEN, page).into_response())
}

/// The page for a sign-in or an approval that GitHub's rate limit stopped. It signs nobody in or
/// out: the limit says nothing about the person. A page, not a redirect, so a browser a door
/// sent through GitHub stops here.
pub fn rate_limited(limited: &RateLimited) -> Response {
    let page = inertia::render("GitHubRateLimited", props! { message => limited.sentence() });
    let response = (StatusCode::SERVICE_UNAVAILABLE, page);

    match limited.seconds_left() {
        Some(seconds) => response
            .with_headers([("retry-after", seconds.to_string())])
            .into_response(),
        None => response.into_response(),
    }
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
