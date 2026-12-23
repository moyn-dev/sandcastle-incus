//! The state of an issue or pull request, asked with a person's token. A job without a person
//! asks with the Kitchen's own GitHub App: `actions::github_app::target_status`.

use laravel::auth::social::Token;
use serde::Deserialize;

use super::{Repository, Source, get, hidden};
use crate::models::TargetState;

/// Whether the issue or pull request is open, closed or merged. `None` when the token may not
/// see it, which says nothing about its state.
pub async fn target_state(token: &Token, repository: &Repository, number: u64) -> laravel::Result<Option<TargetState>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => return Ok(person.state(repository, number)),
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct Answer {
        state: String,
        pull_request: Option<PullRequest>,
    }
    #[derive(Deserialize)]
    struct PullRequest {
        merged_at: Option<String>,
    }

    // GitHub's issues API answers for pull requests too; `merged_at` tells merged from closed.
    let response = get(&api, token, &format!("/repos/{repository}/issues/{number}")).await?;
    if hidden(&response)? {
        return Ok(None);
    }
    let answer: Answer = response.json()?;
    let merged = answer.pull_request.is_some_and(|pull| pull.merged_at.is_some());

    Ok(match answer.state.as_str() {
        _ if merged => Some(TargetState::Merged),
        "open" => Some(TargetState::Open),
        "closed" => Some(TargetState::Closed),
        _ => None,
    })
}
