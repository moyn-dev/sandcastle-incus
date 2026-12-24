//! Whether a repository's owner is an organization or a person (#407): a Launch for an owner
//! without the Kitchen's App says who installs it by this.

use laravel::auth::social::Token;
use serde::Deserialize;

use super::{Source, get, hidden};
use crate::models::AccountType;

/// GitHub's `type` of the account `login`, asked with `token`: `GET /users/{login}`, which answers
/// organizations too. `None` when GitHub shows the token no such account or names a type the
/// Kitchen does not know. Simulated GitHub's person is a personal account and every other
/// owner an organization.
pub async fn account_type(token: &Token, login: &str) -> laravel::Result<Option<AccountType>> {
    #[derive(Deserialize)]
    struct Account {
        #[serde(rename = "type")]
        kind: Option<String>,
    }

    let api = match Source::of(token).await? {
        Source::Simulated(person) if person.login.eq_ignore_ascii_case(login) => {
            return Ok(Some(AccountType::User));
        }
        Source::Simulated(_) => return Ok(Some(AccountType::Organization)),
        Source::Live(api) => api,
    };

    let response = get(&api, token, &format!("/users/{login}")).await?;
    if hidden(&response)? {
        return Ok(None);
    }

    Ok(AccountType::from_github(response.json::<Account>()?.kind.as_deref()))
}
