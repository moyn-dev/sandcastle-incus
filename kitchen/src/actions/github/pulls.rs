//! GitHub's raw answers about a pull request's state, checks and reviews, for
//! `actions::pull_status`, which turns them into what the Box list shows, and for
//! `actions::task_outcomes`, which asks as the Kitchen's App ([`AppReader`]).

use laravel::auth::social::Token;
use laravel::http::client::{self, Response};
use serde::{Deserialize, Serialize};

use super::{Repository, Source, api_url, get, hidden, path_encoded, simulated};
use crate::actions::github_app::InstallationToken;

/// A pull request as `GET /repos/{repo}/pulls/{number}` answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Lines added and removed. A list of pull requests leaves them out.
    #[serde(default)]
    pub additions: Option<i64>,
    #[serde(default)]
    pub deletions: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub sha: String,
    /// `owner:branch`, whose owner is another one for a fork.
    #[serde(default)]
    pub label: Option<String>,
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
    let api = match Source::of(token).await? {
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

/// The pull requests opened from `branch` of the repository itself, open or not, newest first, as
/// GitHub lists them: without `mergeable`.
pub async fn pulls_from_branch(
    token: &Token,
    repository: &Repository,
    branch: &str,
) -> laravel::Result<Vec<PullAnswer>> {
    let head = format!("{}:{}", repository.owner(), branch);

    listed(token, repository, &[("head", head.as_str()), ("per_page", "20")]).await
}

/// The repository's 100 newest pull requests, open or not, newest first, without `mergeable`.
pub async fn recent_pulls(token: &Token, repository: &Repository) -> laravel::Result<Vec<PullAnswer>> {
    listed(token, repository, &[("per_page", "100")]).await
}

async fn listed(token: &Token, repository: &Repository, query: &[(&str, &str)]) -> laravel::Result<Vec<PullAnswer>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            let head = query.iter().find(|(name, _)| *name == "head").map(|(_, head)| *head);
            return Ok(person.pulls(repository, head));
        }
        Source::Live(api) => api,
    };

    let response = get(&api, token, &format!("/repos/{repository}/pulls"))
        .query([("state", "all")])
        .query(query)
        .await?;
    if hidden(&response)? {
        return Ok(Vec::new());
    }

    Ok(response.json()?)
}

#[derive(Deserialize)]
struct Runs {
    #[serde(default)]
    check_runs: Vec<CheckRun>,
}

fn states(response: &Response) -> laravel::Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Status {
        state: String,
    }
    #[derive(Deserialize)]
    struct Combined {
        #[serde(default)]
        statuses: Vec<Status>,
    }

    Ok(response
        .json::<Combined>()?
        .statuses
        .into_iter()
        .map(|status| status.state)
        .collect())
}

/// The state of each commit status on a commit, one request: none when the token may not read
/// them.
pub async fn statuses(token: &Token, repository: &Repository, sha: &str) -> laravel::Result<Vec<String>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            return Ok(person.checks(repository, sha).statuses);
        }
        Source::Live(api) => api,
    };
    let sha = path_encoded(sha);
    let response = get(&api, token, &format!("/repos/{repository}/commits/{sha}/status"))
        .query([("per_page", "100")])
        .await?;
    if hidden(&response)? {
        return Ok(Vec::new());
    }

    states(&response)
}

/// The check runs on a commit, one request: none when the token may not read them.
pub async fn check_runs(token: &Token, repository: &Repository, sha: &str) -> laravel::Result<Vec<CheckRun>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            return Ok(person.checks(repository, sha).runs);
        }
        Source::Live(api) => api,
    };
    let sha = path_encoded(sha);
    let response = get(&api, token, &format!("/repos/{repository}/commits/{sha}/check-runs"))
        .query([("per_page", "100")])
        .await?;
    if hidden(&response)? {
        return Ok(Vec::new());
    }

    Ok(response.json::<Runs>()?.check_runs)
}

/// The reviews submitted on a pull request, oldest first.
pub async fn reviews(token: &Token, repository: &Repository, number: u64) -> laravel::Result<Vec<ReviewAnswer>> {
    let api = match Source::of(token).await? {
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

/// How many requests a run may still send to GitHub.
#[derive(Debug)]
pub struct Budget {
    left: u32,
    /// Requests an hour the App keeps for its Boxes, whose tokens share its limit.
    reserve: i64,
}

/// The run sent all the requests it may. What it did not ask is asked by a later one.
#[derive(Debug, thiserror::Error)]
#[error("the run has no request to GitHub left")]
pub struct BudgetSpent;

impl Budget {
    pub fn new(requests: u32, reserve: i64) -> Self {
        Self {
            left: requests,
            reserve,
        }
    }

    fn spend(&mut self) -> laravel::Result<()> {
        self.left = self.left.checked_sub(1).ok_or(BudgetSpent)?;

        Ok(())
    }

    /// Ends the run once GitHub says that the App has only its reserve left.
    fn note(&mut self, response: &Response) {
        let remaining: Option<i64> = response
            .header("x-ratelimit-remaining")
            .and_then(|value| value.trim().parse().ok());
        if remaining.is_some_and(|remaining| remaining < self.reserve) {
            self.left = 0;
        }
    }
}

/// The Kitchen's own App, asking about one repository's pull requests with no person behind it.
/// Each request is taken from the run's budget first.
pub struct AppReader<'a> {
    token: InstallationToken,
    repository: &'a Repository,
    budget: &'a mut Budget,
}

impl<'a> AppReader<'a> {
    pub fn new(token: InstallationToken, repository: &'a Repository, budget: &'a mut Budget) -> Self {
        Self {
            token,
            repository,
            budget,
        }
    }

    /// `None` when the App sees no such pull request.
    pub async fn pull(&mut self, number: u64) -> laravel::Result<Option<PullAnswer>> {
        let response = self.get(&format!("pulls/{number}"), &[]).await?;
        if hidden(&response)? {
            return Ok(None);
        }

        Ok(Some(response.json()?))
    }

    /// The pull requests opened from `branch` of the repository itself, or its 100 newest, open or
    /// not, newest first.
    pub async fn pulls(&mut self, branch: Option<&str>) -> laravel::Result<Vec<PullAnswer>> {
        let head = branch.map(|branch| format!("{}:{branch}", self.repository.owner()));
        let mut query = vec![("state", "all"), ("per_page", "100")];
        query.extend(head.as_deref().map(|head| ("head", head)));
        let response = self.get("pulls", &query).await?;
        if hidden(&response)? {
            return Ok(Vec::new());
        }

        Ok(response.json()?)
    }

    /// The checks on a commit, `None` when the App may not read the check runs or the statuses:
    /// what it does not see could have failed.
    pub async fn checks(&mut self, sha: &str) -> laravel::Result<Option<CheckAnswer>> {
        let sha = path_encoded(sha);
        let response = self
            .get(&format!("commits/{sha}/check-runs"), &[("per_page", "100")])
            .await?;
        if hidden(&response)? {
            return Ok(None);
        }
        let runs = response.json::<Runs>()?.check_runs;
        let response = self
            .get(&format!("commits/{sha}/status"), &[("per_page", "100")])
            .await?;
        if hidden(&response)? {
            return Ok(None);
        }

        Ok(Some(CheckAnswer {
            statuses: states(&response)?,
            runs,
        }))
    }

    async fn get(&mut self, path: &str, query: &[(&str, &str)]) -> laravel::Result<Response> {
        self.budget.spend()?;
        let response = client::get(format!("{}/repos/{}/{path}", api_url(), self.repository))
            .token(self.token.secret())
            .accept("application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
            .user_agent(&laravel::config().app.name)
            .query(query)
            .await?;
        self.budget.note(&response);

        Ok(response)
    }
}
