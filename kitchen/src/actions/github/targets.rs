//! What GitHub says about a pull request or a repository as a Launch Target.

use laravel::auth::social::Token;
use serde::Deserialize;

use super::{Repository, Source, get, hidden};

/// A pull request as a Box needs it: its title and the branch it lands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub title: String,
    pub head_branch: String,
    /// The head branch is in another repository, or in one that was deleted. A Box's token
    /// cannot push there.
    pub from_fork: bool,
}

/// The repository's pull request with this number, when it exists and the person may read it.
pub async fn pull_request(token: &Token, repository: &Repository, number: u64) -> laravel::Result<Option<PullRequest>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => return Ok(person.pull_request(repository, number)),
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct HeadRepository {
        full_name: String,
    }
    #[derive(Deserialize)]
    struct Head {
        #[serde(rename = "ref")]
        branch: String,
        repo: Option<HeadRepository>,
    }
    #[derive(Deserialize)]
    struct Base {
        repo: Option<HeadRepository>,
    }
    #[derive(Deserialize)]
    struct Answer {
        title: String,
        head: Head,
        base: Option<Base>,
    }

    let response = get(&api, token, &format!("/repos/{repository}/pulls/{number}")).await?;
    if hidden(&response)? {
        return Ok(None);
    }
    let answer: Answer = response.json()?;
    // The base's name, not the one asked for: GitHub follows a renamed repository to its new name.
    let base = answer
        .base
        .and_then(|base| base.repo)
        .map_or_else(|| repository.to_string(), |base| base.full_name);
    let from_fork = !answer
        .head
        .repo
        .is_some_and(|head| head.full_name.eq_ignore_ascii_case(&base));

    Ok(Some(PullRequest {
        title: answer.title,
        head_branch: answer.head.branch,
        from_fork,
    }))
}

/// The repository's default branch, when the person may read the repository.
pub async fn default_branch(token: &Token, repository: &Repository) -> laravel::Result<Option<String>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => return Ok(person.default_branch(repository)),
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct Answer {
        default_branch: String,
    }

    let response = get(&api, token, &format!("/repos/{repository}")).await?;
    if hidden(&response)? {
        return Ok(None);
    }

    Ok(Some(response.json::<Answer>()?.default_branch))
}
