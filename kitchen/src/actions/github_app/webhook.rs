//! GitHub's webhooks to the App: issue and pull request events keep a Box's title and state
//! current without waiting for a sign-in, installation events record where the App is
//! installed. Every event is safe to receive twice.

use std::collections::BTreeMap;

use laravel::model::update;
use laravel::time::Timestamp;
use ring::hmac;
use serde::Deserialize;

use super::installations::{self, Account, target_state};
use crate::actions::github::Repository;
use crate::actions::pull_status::PullState;
use crate::actions::task_outcomes::{self, Learned};
use crate::models::{BoxRecord, GitHubInstallation, RepositoryNames, RepositorySelection, TargetState};

/// Whether GitHub signed `body` with the App's webhook secret. `signature` is the
/// `X-Hub-Signature-256` header, `sha256=<hex>`.
pub fn signed(secret: &str, body: &[u8], signature: Option<&str>) -> bool {
    let Some(hex) = signature.and_then(|signature| signature.strip_prefix("sha256=")) else {
        return false;
    };
    if hex.len() != 64 || !hex.is_ascii() {
        return false;
    }
    let Ok(expected) = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16))
        .collect::<Result<Vec<u8>, _>>()
    else {
        return false;
    };

    hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()), body, &expected).is_ok()
}

/// What an event changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    /// The title and state of this many Boxes.
    Boxes(u64),
    Installation,
    /// An event the Kitchen has no use for.
    Ignored,
}

#[derive(Deserialize)]
struct Named {
    full_name: String,
}

#[derive(Deserialize)]
struct IssueEvent {
    issue: Issue,
    repository: Named,
}

#[derive(Deserialize)]
struct Issue {
    number: u64,
    title: String,
    state: String,
    updated_at: Option<Timestamp>,
    /// Present when the issue is a pull request, which has events of its own.
    pull_request: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct PullRequestEvent {
    pull_request: PullRequest,
    repository: Named,
}

#[derive(Deserialize)]
struct PullRequest {
    number: u64,
    title: String,
    state: String,
    updated_at: Option<Timestamp>,
    #[serde(default)]
    merged: bool,
    merged_at: Option<Timestamp>,
    #[serde(default)]
    draft: bool,
    additions: Option<i64>,
    deletions: Option<i64>,
    head: Option<Head>,
}

#[derive(Deserialize)]
struct Head {
    #[serde(rename = "ref")]
    branch: String,
    sha: String,
    /// `None` once a fork is gone.
    repo: Option<Named>,
}

#[derive(Deserialize)]
struct InstallationEvent {
    action: String,
    installation: Installation,
    repositories: Option<Vec<Named>>,
    #[serde(default)]
    repositories_added: Vec<Named>,
    #[serde(default)]
    repositories_removed: Vec<Named>,
}

#[derive(Deserialize)]
struct Installation {
    id: u64,
    account: Account,
    repository_selection: Option<String>,
    #[serde(default)]
    permissions: BTreeMap<String, String>,
    suspended_at: Option<String>,
}

/// Applies one verified event. The inner error is a payload that is not what GitHub sends for
/// the event.
pub async fn handle(event: &str, body: &[u8]) -> laravel::Result<Result<Handled, serde_json::Error>> {
    Ok(match event {
        "issues" => match serde_json::from_slice::<IssueEvent>(body) {
            Ok(event) if event.issue.pull_request.is_some() => Ok(Handled::Ignored),
            Ok(event) => {
                let state = target_state(&event.issue.state, false);
                let boxes = update_boxes("issues", &event.repository.full_name, &event.issue, state).await?;
                Ok(Handled::Boxes(boxes))
            }
            Err(error) => Err(error),
        },
        "pull_request" => match serde_json::from_slice::<PullRequestEvent>(body) {
            Ok(event) => {
                let pull = event.pull_request;
                learn(&event.repository.full_name, &pull).await?;
                let state = target_state(&pull.state, pull.merged || pull.merged_at.is_some());
                let issue = Issue {
                    number: pull.number,
                    title: pull.title,
                    state: pull.state,
                    updated_at: pull.updated_at,
                    pull_request: None,
                };
                let boxes = update_boxes("pull", &event.repository.full_name, &issue, state).await?;
                Ok(Handled::Boxes(boxes))
            }
            Err(error) => Err(error),
        },
        "installation" | "installation_repositories" => match serde_json::from_slice::<InstallationEvent>(body) {
            Ok(event) => {
                installation(event).await?;
                Ok(Handled::Installation)
            }
            Err(error) => Err(error),
        },
        _ => Ok(Handled::Ignored),
    })
}

/// Keeps what the event says of the pull request of a task (`actions::task_outcomes`). It says
/// nothing of the checks.
async fn learn(full_name: &str, pull: &PullRequest) -> laravel::Result<()> {
    let Ok(repository) = full_name.parse::<Repository>() else {
        return Ok(());
    };
    let own = |head: &&Head| {
        head.repo
            .as_ref()
            .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(full_name))
    };
    task_outcomes::record(
        &repository,
        &Learned {
            number: pull.number,
            branch: pull.head.as_ref().filter(own).map(|head| head.branch.clone()),
            head_sha: pull.head.as_ref().map(|head| head.sha.clone()),
            state: match target_state(&pull.state, pull.merged || pull.merged_at.is_some()) {
                TargetState::Merged => PullState::Merged,
                TargetState::Closed => PullState::Closed,
                TargetState::Open if pull.draft => PullState::Draft,
                TargetState::Open => PullState::Open,
            },
            checks_green: None,
            changed_lines: pull
                .additions
                .zip(pull.deletions)
                .map(|(added, removed)| added + removed),
            merged_at: pull.merged_at,
            updated_at: pull.updated_at,
        },
    )
    .await
}

async fn update_boxes(kind: &str, full_name: &str, issue: &Issue, state: TargetState) -> laravel::Result<u64> {
    let boxes = BoxRecord::query()
        .filter(BoxRecord::kind.eq(kind) & BoxRecord::number.eq(issue.number))
        .get()
        .await?;

    let mut updated = 0;
    for mut record in boxes {
        // GitHub compares repository names without case, and a Box keeps the name as launched.
        if !record
            .target()?
            .repository()
            .is_some_and(|repository| repository.to_string().eq_ignore_ascii_case(full_name))
        {
            continue;
        }
        // GitHub does not deliver in order, and a delivery can be sent again much later.
        if let (Some(seen), Some(sent)) = (record.target_updated_at, issue.updated_at)
            && sent < seen
        {
            continue;
        }
        update!(record {
            title: Some(issue.title.clone()),
            target_state: Some(state),
            target_updated_at: issue.updated_at.or(record.target_updated_at),
        })
        .await?;
        updated += 1;
    }

    Ok(updated)
}

async fn installation(event: InstallationEvent) -> laravel::Result<()> {
    let id = event.installation.id;
    if event.action == "deleted" {
        return installations::forget(id).await;
    }

    let names = |listed: Vec<Named>| listed.into_iter().map(|named| named.full_name).collect::<Vec<_>>();
    let repositories = match event.repositories {
        Some(listed) => Some(names(listed)),
        None if event.repositories_added.is_empty() && event.repositories_removed.is_empty() => None,
        None => {
            let recorded = GitHubInstallation::first_where(GitHubInstallation::installation_id.eq(id))
                .await?
                .and_then(|installation| installation.repositories);
            // The event names what changed. Without a recorded list there is nothing to change,
            // as when an installation goes from all repositories to selected ones.
            let Some(RepositoryNames(mut kept)) = recorded else {
                if let Some(app) = super::stored().await? {
                    installations::sync(&app).await?;
                }
                return Ok(());
            };
            let removed = names(event.repositories_removed);
            kept.retain(|name| !removed.iter().any(|gone| gone.eq_ignore_ascii_case(name)));
            for added in names(event.repositories_added) {
                if !kept.iter().any(|name| name.eq_ignore_ascii_case(&added)) {
                    kept.push(added);
                }
            }
            Some(kept)
        }
    };

    installations::record(
        id,
        &event.installation.account,
        RepositorySelection::from_github(event.installation.repository_selection.as_deref()),
        event.installation.permissions,
        event.installation.suspended_at.is_some(),
        repositories,
    )
    .await?;

    Ok(())
}
