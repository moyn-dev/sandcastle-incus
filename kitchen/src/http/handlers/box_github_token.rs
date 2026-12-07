use laravel::prelude::*;

use crate::actions::box_github::{self, RenewalRefused};
use crate::actions::github_app::BoxTokenRefused;

const USAGE: &str = "POST secret=<the Box's renewal secret>, form-encoded.\n";

const LAUNCHED_BEFORE: &str = "This Box holds its launcher's GitHub token, which the Kitchen no longer renews. \
     Launch the Box again: it then gets the Kitchen's own token for its repository.\n";

#[laravel::input]
pub struct Renewal {
    secret: Option<String>,
    refresh_token: Option<String>,
}

/// A Box renews its GitHub token. Its renewal secret is the credential: a Box has no session.
/// The answer is the two lines `images/box/github-token.sh` reads. Nothing is logged.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let renewal = request.parse::<Renewal>().ok();
    let secret = renewal
        .as_ref()
        .and_then(|renewal| renewal.secret.as_deref())
        .filter(|secret| !secret.is_empty());
    let Some(secret) = secret else {
        // A Box launched before #296 sends its launcher's refresh token.
        if renewal.is_some_and(|renewal| renewal.refresh_token.is_some_and(|token| !token.is_empty())) {
            return Ok((StatusCode::GONE, LAUNCHED_BEFORE).into_response());
        }
        return Ok((StatusCode::BAD_REQUEST, USAGE).into_response());
    };

    Ok(match box_github::renew(secret).await? {
        Ok(renewed) => (
            StatusCode::OK,
            format!(
                "access_token={}\nexpires_at={}\n",
                renewed.token.secret(),
                renewed.expires_at.as_second()
            ),
        )
            .into_response(),
        Err(refused @ RenewalRefused::Token(BoxTokenRefused::Unavailable(_) | BoxTokenRefused::NotGranted { .. })) => {
            (StatusCode::SERVICE_UNAVAILABLE, format!("{refused}\n")).into_response()
        }
        Err(refused) => (StatusCode::FORBIDDEN, format!("{refused}\n")).into_response(),
    })
}
