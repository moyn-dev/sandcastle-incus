//! Whether an account already has a fork of a repository (#458). The Kitchen never creates one:
//! that needs the App permission `administration: write`, which would flow into every
//! launcher-mode Box's token.

use laravel::auth::social::Token;
use serde::Deserialize;

use super::{Repository, Source, get, hidden};

/// What an account holds under a repository's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SameName {
    /// No repository of that name that the token can see.
    Nothing,
    /// A fork of the repository, by GitHub's name for it now.
    Fork(Repository),
    /// A repository of that name that is no fork of the repository.
    Other,
}

/// What `owner` holds under `upstream`'s name, asked with `token`: `GET /repos/{owner}/{name}`.
/// Only that one name in that one account is looked at. It is a fork of `upstream` when GitHub
/// says `fork` and names `upstream` as its `parent` or `source`, without case.
pub async fn same_name(token: &Token, owner: &str, upstream: &Repository) -> laravel::Result<SameName> {
    let asked: Repository = format!("{owner}/{}", upstream.name()).parse()?;
    let api = match Source::of(token).await? {
        Source::Simulated(person) => return Ok(person.same_name(&asked, upstream)),
        Source::Live(api) => api,
    };

    let response = get(&api, token, &format!("/repos/{asked}")).await?;
    if hidden(&response)? {
        return Ok(SameName::Nothing);
    }

    response.json::<Repo>()?.judged(owner, upstream)
}

#[derive(Deserialize)]
struct Named {
    full_name: String,
}

/// GitHub's answer to `GET /repos/{owner}/{repo}`, as far as a fork goes.
#[derive(Deserialize)]
struct Repo {
    full_name: String,
    #[serde(default)]
    fork: bool,
    parent: Option<Named>,
    source: Option<Named>,
}

impl Repo {
    fn judged(self, owner: &str, upstream: &Repository) -> laravel::Result<SameName> {
        let found: Repository = self.full_name.parse()?;
        let of_upstream = [&self.parent, &self.source]
            .into_iter()
            .flatten()
            .any(|named| named.full_name.eq_ignore_ascii_case(&upstream.to_string()));

        // GitHub follows a moved repository's old name, which can lead out of the account.
        let in_account = found.owner().eq_ignore_ascii_case(owner);

        Ok(if self.fork && of_upstream && in_account {
            SameName::Fork(found)
        } else {
            SameName::Other
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn judged(answer: serde_json::Value) -> SameName {
        let repo: Repo = serde_json::from_value(answer).unwrap();
        repo.judged("Lena", &"Moyn-Dev/Kitchen".parse().unwrap()).unwrap()
    }

    #[test]
    fn a_fork_of_the_upstream_by_parent_or_source_without_case_is_a_fork() {
        let fork = SameName::Fork("lena/kitchen".parse().unwrap());
        assert_eq!(
            judged(json!({"full_name": "lena/kitchen", "fork": true, "parent": {"full_name": "moyn-dev/kitchen"}})),
            fork
        );
        assert_eq!(
            judged(json!({
                "full_name": "lena/kitchen", "fork": true,
                "parent": {"full_name": "middle/kitchen"}, "source": {"full_name": "MOYN-DEV/kitchen"},
            })),
            fork
        );
    }

    #[test]
    fn anything_else_of_that_name_is_no_fork_of_the_upstream() {
        for answer in [
            json!({"full_name": "lena/kitchen", "fork": false}),
            json!({"full_name": "lena/kitchen", "fork": true, "parent": {"full_name": "other/kitchen"}}),
            json!({"full_name": "elsewhere/kitchen", "fork": true, "parent": {"full_name": "moyn-dev/kitchen"}}),
        ] {
            assert_eq!(judged(answer), SameName::Other);
        }
    }
}
