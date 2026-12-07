use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::cli_tokens::{self, Revoked};
use crate::http::cli_json;
use crate::models::User;

#[laravel::input]
pub struct CutOffLogin {
    login: Option<String>,
}

/// `sc kitchen token revoke --login <login>`: a Kitchen admin ends every CLI token and browser
/// session of a person at once.
pub async fn store(Authenticated(user): Authenticated<User>, request: Request) -> laravel::Result<Response> {
    let login = request
        .parse::<CutOffLogin>()
        .ok()
        .and_then(|input| input.login)
        .map(|login| login.trim().to_owned())
        .filter(|login| !login.is_empty());
    let Some(login) = login else {
        return Ok(cli_json::invalid("login", "Name the login whose tokens to revoke."));
    };
    let revoked: Revoked = cli_tokens::revoke_all_of(&user, &login).await?;

    Ok(Json(revoked).into_response())
}
