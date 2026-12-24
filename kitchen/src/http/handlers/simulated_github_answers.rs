use laravel::config::Section;
use laravel::prelude::*;
use subtle::ConstantTimeEq;

use crate::actions::github::{self, Repository, RepositoryAccess};
use crate::config::github::GitHub;

/// What simulated GitHub answers from now on about one repository (#567): `access` (`none`,
/// `read`, `write` or `admin`) is what it tells `login` they may do with it whatever their token
/// says, and `token` gives the token's answer again; `hang` (`true` or `false`) makes every
/// question about it wait without an answer. It is how the e2e takes access away while a page is
/// open, without changing anything on GitHub.
#[laravel::input]
pub struct SimulatedAnswer {
    token: String,
    repository: String,
    login: Option<String>,
    access: Option<String>,
    hang: Option<bool>,
}

/// Sets what simulated GitHub answers, given the shared simulate token. The route exists only
/// when `KITCHEN_SIMULATE_GITHUB_TOKEN` is set.
pub async fn store(github: Section<GitHub>, request: Request) -> laravel::Result<Response> {
    let input: SimulatedAnswer = request.parse()?;
    let Some(expected) = &github.simulate_token else {
        return Err(laravel::abort(404));
    };
    if !bool::from(input.token.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(laravel::abort_with(403, "The simulate token is wrong."));
    }
    let repository: Repository = input
        .repository
        .parse()
        .map_err(|_| laravel::abort_with(422, "repository is owner/name."))?;

    if let Some(access) = &input.access {
        let Some(login) = &input.login else {
            return Err(laravel::abort_with(422, "access needs a login."));
        };
        let access = match access.as_str() {
            "none" => Some(RepositoryAccess::None),
            "read" => Some(RepositoryAccess::Read),
            "write" => Some(RepositoryAccess::Write),
            "admin" => Some(RepositoryAccess::Admin),
            "token" => None,
            _ => return Err(laravel::abort_with(422, "access is none, read, write, admin or token.")),
        };
        github::set_simulated_answer(login, &repository, access).await?;
    }
    if let Some(hang) = input.hang {
        github::set_simulated_hang(&repository, hang).await?;
    }

    Ok(StatusCode::NO_CONTENT.into_response())
}
