use laravel::prelude::*;

use crate::actions::links::read::{self, ReadRefused};
use crate::actions::links::x::XRefused;

const USAGE: &str = "POST secret=<KITCHEN_READ_SECRET> and url=<a link>, form-encoded.\n";

#[laravel::input]
pub struct Read {
    secret: Option<String>,
    url: Option<String>,
}

/// A Link Box reads its source (#613). Its read secret is the credential: a Box has no session.
/// The answer is framed Markdown as `text/plain`, never HTML; a refusal is one sentence.
pub async fn store(request: Request) -> laravel::Result<Response> {
    let asked = request.parse::<Read>().ok();
    let secret = asked.as_ref().and_then(|asked| asked.secret.as_deref());
    let url = asked.as_ref().and_then(|asked| asked.url.as_deref());
    let (Some(secret), Some(url)) = (secret, url) else {
        return Ok((StatusCode::BAD_REQUEST, USAGE).into_response());
    };

    Ok(match read::read(secret, url).await? {
        Ok(framed) => (StatusCode::OK, framed.as_str().to_owned()).into_response(),
        Err(refused) => (status(&refused), format!("{refused}\n")).into_response(),
    })
}

fn status(refused: &ReadRefused) -> StatusCode {
    match refused {
        ReadRefused::Unknown | ReadRefused::Left => StatusCode::FORBIDDEN,
        ReadRefused::Unconfirmed | ReadRefused::X(XRefused::NoKey | XRefused::Unreadable(_)) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        ReadRefused::WebNotYet | ReadRefused::NotALink | ReadRefused::Article(_) => StatusCode::UNPROCESSABLE_ENTITY,
        ReadRefused::X(XRefused::NotFound) => StatusCode::NOT_FOUND,
        ReadRefused::X(XRefused::OverBudget(_)) => StatusCode::TOO_MANY_REQUESTS,
        ReadRefused::X(XRefused::Failed(_)) => StatusCode::BAD_GATEWAY,
    }
}
