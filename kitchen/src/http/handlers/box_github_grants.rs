use laravel::prelude::*;

use crate::actions::box_github::grants;

const USAGE: &str = "POST secret=<the Box's renewal secret>, repository=<name or owner/name> and \
     permissions=<name:level ...>, form-encoded.\n";

#[laravel::input]
pub struct GrantAsk {
    secret: Option<String>,
    repository: Option<String>,
    permissions: Option<String>,
}

/// A Box asks for a token for one repository beyond its main token (#435), with its renewal
/// secret as the credential. The answer is the four lines `images/box/github-token.sh ask`
/// reads, or one sentence: `400` for an ask that is malformed, `503` for a refusal that may pass
/// by itself, `403` for one that stands until a person changes something.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let ask = request.parse::<GrantAsk>().ok();
    let Some(ask) = ask.filter(|ask| ask.secret.as_deref().is_some_and(|secret| !secret.is_empty())) else {
        return Ok((StatusCode::BAD_REQUEST, USAGE).into_response());
    };
    let answer = grants::ask(
        ask.secret.as_deref().unwrap_or_default(),
        ask.repository.as_deref().unwrap_or_default(),
        ask.permissions.as_deref().unwrap_or_default(),
        request.ip(),
    )
    .await?;

    Ok(match answer {
        Ok(granted) => (
            StatusCode::OK,
            format!(
                "access_token={}\nexpires_at={}\nrepository={}\npermissions={}\n",
                granted.token.secret(),
                granted.expires_at.as_second(),
                granted.repository,
                granted.permissions
            ),
        )
            .into_response(),
        Err(refused) => (refused.status(), format!("{refused}\n")).into_response(),
    })
}
