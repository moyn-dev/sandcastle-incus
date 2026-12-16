//! GitHub's raw answers about a pull request's state, checks and reviews, for
//! `actions::pull_status`, which turns them into what the Box list shows.

use laravel::auth::social::Token;
use serde::Deserialize;

use super::{Repository, Source, get, hidden, path_encoded, simulated};

/// A pull request as `GET /repos/{repo}/pulls/{number}` answers it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PullAnswer {
    pub number: u64,
    pub html_url: String,
    pub title: String,
    #[serde(default)]
    pub draft: bool,
    /// `open` or `closed`.
    pub state: String,
    pub merged_at: Option<String>,
    /// `None` while GitHub is still computing it.
    pub mergeable: Option<bool>,
    pub mergeable_state: Option<String>,
    pub head: Head,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Head {
    pub sha: String,
}

/// One check run on a commit.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CheckRun {
    /// `queued`, `in_progress`, `completed`, ...
    pub status: String,
    /// Set once the run completed: `success`, `failure`, `neutral`, `skipped`, ...
    pub conclusion: Option<String>,
}

/// What GitHub says of the checks on a commit: each commit status's state (`error`, `failure`,
/// `pending`, `success`) and the check runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckAnswer {
    pub statuses: Vec<String>,
    pub runs: Vec<CheckRun>,
}

/// One submitted review, oldest first as GitHub lists them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewAnswer {
    pub reviewer: String,
    /// `APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`, `DISMISSED` or `PENDING`.
    pub state: String,
}

/// The repository's pull request with this number, when it exists and the person may read it.
pub async fn pull(token: &Token, repository: &Repository, number: u64) -> laravel::Result<Option<PullAnswer>> {
    let api = match Source::of(token)? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            return Ok(person.pull(repository, number));
        }
        Source::Live(api) => api,
    };

    let response = get(&api, token, &format!("/repos/{repository}/pulls/{number}")).await?;
    if hidden(&response)? {
        return Ok(None);
    }

    Ok(Some(response.json()?))
}

/// The newest pull request opened from `branch` of the repository itself, open or not.
pub async fn pull_from_branch(
    token: &Token,
    repository: &Repository,
    branch: &str,
) -> laravel::Result<Option<PullAnswer>> {
    let api = match Source::of(token)? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            return Ok(person.pull_from_branch(repository, branch));
        }
        Source::Live(api) => api,
    };

    let head = format!("{}:{}", repository.owner(), branch);
    let response = get(&api, token, &format!("/repos/{repository}/pulls"))
        .query([("head", head.as_str()), ("state", "all"), ("per_page", "1")])
        .await?;
    if hidden(&response)? {
        return Ok(None);
    }
    // GitHub lists the newest first. The list leaves out `mergeable`, so the pull request is
    // asked for itself...
    let Some(listed) = response.json::<Vec<PullAnswer>>()?.into_iter().next() else {
        return Ok(None);
    };

    pull(token, repository, listed.number).await
}

/// The commit statuses and check runs on a commit. A token that may not read them (a GitHub
/// App's user token without `checks` or `statuses`) gets none, not an error.
pub async fn checks(token: &Token, repository: &Repository, sha: &str) -> laravel::Result<CheckAnswer> {
    let api = match Source::of(token)? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            return Ok(person.checks(repository, sha));
        }
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct Status {
        state: String,
    }
    #[derive(Deserialize)]
    struct Combined {
        #[serde(default)]
        statuses: Vec<Status>,
    }
    #[derive(Deserialize)]
    struct Runs {
        #[serde(default)]
        check_runs: Vec<CheckRun>,
    }

    let sha = path_encoded(sha);
    let mut answer = CheckAnswer::default();
    let response = get(&api, token, &format!("/repos/{repository}/commits/{sha}/status"))
        .query([("per_page", "100")])
        .await?;
    if !hidden(&response)? {
        answer.statuses = response
            .json::<Combined>()?
            .statuses
            .into_iter()
            .map(|status| status.state)
            .collect();
    }
    let response = get(&api, token, &format!("/repos/{repository}/commits/{sha}/check-runs"))
        .query([("per_page", "100")])
        .await?;
    if !hidden(&response)? {
        answer.runs = response.json::<Runs>()?.check_runs;
    }

    Ok(answer)
}

/// The reviews submitted on a pull request, oldest first.
pub async fn reviews(token: &Token, repository: &Repository, number: u64) -> laravel::Result<Vec<ReviewAnswer>> {
    let api = match Source::of(token)? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            return Ok(person.reviews(repository, number));
        }
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct Reviewer {
        login: String,
    }
    #[derive(Deserialize)]
    struct Review {
        user: Option<Reviewer>,
        state: String,
    }

    let response = get(&api, token, &format!("/repos/{repository}/pulls/{number}/reviews"))
        .query([("per_page", "100")])
        .await?;
    if hidden(&response)? {
        return Ok(Vec::new());
    }

    Ok(response
        .json::<Vec<Review>>()?
        .into_iter()
        .map(|review| ReviewAnswer {
            reviewer: review.user.map(|user| user.login).unwrap_or_default(),
            state: review.state,
        })
        .collect())
}
