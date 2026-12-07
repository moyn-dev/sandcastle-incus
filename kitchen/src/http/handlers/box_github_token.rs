use laravel::prelude::*;

use crate::actions::github;

const USAGE: &str = "POST refresh_token=<the refresh token>, form-encoded.\n";

#[laravel::input]
pub struct Renewal {
    refresh_token: Option<String>,
}

/// A Box renews its GitHub token. The refresh token is the credential: a Box has no session. The
/// answer is the three lines `images/box/github-token.sh` reads. Nothing is stored or logged.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let refresh_token = request
        .parse::<Renewal>()
        .ok()
        .and_then(|renewal| renewal.refresh_token)
        .filter(|token| !token.is_empty());
    let Some(refresh_token) = refresh_token else {
        return Ok((StatusCode::BAD_REQUEST, USAGE).into_response());
    };

    Ok(match github::refresh(&refresh_token).await? {
        Ok(renewed) => (
            StatusCode::OK,
            format!(
                "access_token={}\nrefresh_token={}\nexpires_at={}\n",
                renewed.access_token, renewed.refresh_token, renewed.expires_at
            ),
        )
            .into_response(),
        Err(refused) => (StatusCode::FORBIDDEN, format!("{refused}\n")).into_response(),
    })
}
