use std::collections::{BTreeMap, BTreeSet};

use laravel::auth::social::Token;
use laravel::cache;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::pulls::{CheckAnswer, CheckRun, Head, PullAnswer, ReviewAnswer};
use super::{
    GitRef, Issue, IssueState, Person, PullRequest, Repository, RepositoryAccess, ResolvedRepository, SameName,
};
use crate::models::TargetState;

const ACCESS_PREFIX: &str = "simulated:";

/// The refresh token a simulated sign-in carries, as a real one does.
const SIMULATED_REFRESH_TOKEN: &str = "simulated_refresh_token";

/// Where simulated GitHub keeps who left the organization. A simulated token carries its person
/// as they were when it was issued, so it cannot say that they left afterwards.
const ROSTER: &str = "database";

/// Records whether simulated GitHub counts the login as a member from now on.
pub async fn set_member(login: &str, member: bool) -> laravel::Result<()> {
    let store = cache::store(ROSTER)?;
    if member {
        store.forget(&left_key(login)).await?;
    } else {
        store.put(&left_key(login), true, (10 * 365).days()).await?;
    }

    Ok(())
}

/// Whether simulated GitHub was told that the login left the organization.
pub async fn left(login: &str) -> laravel::Result<bool> {
    cache::store(ROSTER)?.has(&left_key(login)).await
}

/// Records what simulated GitHub lets the login do on the repository from now on. A renewal has
/// no person's token to read it from, so a Launch notes it here and a test changes it.
pub async fn set_access(login: &str, repository: &Repository, access: RepositoryAccess) -> laravel::Result<()> {
    cache::store(ROSTER)?
        .put(&access_key(login, repository), access, (10 * 365).days())
        .await
}

/// What simulated GitHub lets the login do on the repository now. An error while the repository
/// is in trouble ([`set_trouble`]).
pub async fn access(login: &str, repository: &Repository) -> laravel::Result<RepositoryAccess> {
    troubled(repository).await?;

    Ok(cache::store(ROSTER)?
        .get(&access_key(login, repository))
        .await?
        .unwrap_or(RepositoryAccess::None))
}

/// Keeps the person as their last sign-in gave them, for what the Kitchen asks simulated GitHub
/// without their token: a Box's ask for a grant reads repositories and files as the App would.
pub async fn remember(person: &SimulatedPerson) -> laravel::Result<()> {
    cache::store(ROSTER)?
        .put(&person_key(&person.login), person.clone(), (10 * 365).days())
        .await
}

/// The person as [`remember`] kept them, or one who signed in with nothing said about them.
pub async fn remembered(login: &str) -> laravel::Result<SimulatedPerson> {
    Ok(cache::store(ROSTER)?
        .get(&person_key(login))
        .await?
        .unwrap_or_else(|| SimulatedPerson {
            login: login.to_ascii_lowercase(),
            ..SimulatedPerson::default()
        }))
}

fn person_key(login: &str) -> String {
    format!("simulated-github:person:{}", login.to_ascii_lowercase())
}

/// From now on simulated GitHub answers an error to every question about the repository, as
/// GitHub does when it fails. `false` ends that.
pub async fn set_trouble(repository: &Repository, trouble: bool) -> laravel::Result<()> {
    let store = cache::store(ROSTER)?;
    if trouble {
        store.put(&trouble_key(repository), true, (10 * 365).days()).await?;
    } else {
        store.forget(&trouble_key(repository)).await?;
    }

    Ok(())
}

pub(super) async fn troubled(repository: &Repository) -> laravel::Result<()> {
    if cache::store(ROSTER)?.has(&trouble_key(repository)).await? {
        return Err(laravel::Error::msg(format!(
            "simulated GitHub answered HTTP 502 about {repository}"
        )));
    }

    Ok(())
}

/// Notes which sibling repositories the Box token that simulated GitHub just handed out for
/// `own` would reach. The simulated token itself reaches nothing, so this is where a test and
/// the E2E read what a real one would be for.
pub async fn note_reach(own: &Repository, siblings: &[String]) -> laravel::Result<()> {
    cache::store(ROSTER)?
        .put(&reach_key(own), siblings.to_vec(), (10 * 365).days())
        .await
}

/// The sibling repositories the last simulated Box token for `own` would reach. `None` when
/// none was handed out.
pub async fn reach(own: &Repository) -> laravel::Result<Option<Vec<String>>> {
    cache::store(ROSTER)?.get(&reach_key(own)).await
}

/// Notes the refs a simulated Keep would have pushed to the repository (ADR-0008, decision 28),
/// so simulated GitHub answers them from then on, as GitHub would after a push.
pub async fn note_refs(repository: &Repository, refs: &[GitRef]) -> laravel::Result<()> {
    cache::store(ROSTER)?
        .put(&refs_key(repository), refs.to_vec(), (10 * 365).days())
        .await
}

/// The branches and tags simulated GitHub answers for the repository: what a simulated Keep
/// noted, else none for one the sign-in marks `empty`, else `main`.
pub(crate) async fn refs(person: &SimulatedPerson, repository: &Repository) -> laravel::Result<Vec<GitRef>> {
    troubled(repository).await?;
    if let Some(noted) = cache::store(ROSTER)?.get(&refs_key(repository)).await? {
        return Ok(noted);
    }
    if person.is_empty_repository(repository) {
        return Ok(Vec::new());
    }

    Ok(vec![GitRef {
        name: "refs/heads/main".to_owned(),
        object: "5151515151515151515151515151515151515151".to_owned(),
    }])
}

fn refs_key(repository: &Repository) -> String {
    format!("simulated-github:refs:{}", repository.to_string().to_ascii_lowercase())
}

fn trouble_key(repository: &Repository) -> String {
    format!(
        "simulated-github:trouble:{}",
        repository.to_string().to_ascii_lowercase()
    )
}

fn reach_key(own: &Repository) -> String {
    format!("simulated-github:reach:{}", own.to_string().to_ascii_lowercase())
}

fn access_key(login: &str, repository: &Repository) -> String {
    format!(
        "simulated-github:access:{}:{}",
        login.to_ascii_lowercase(),
        repository.to_string().to_ascii_lowercase()
    )
}

fn left_key(login: &str) -> String {
    format!("simulated-github:left:{}", login.to_ascii_lowercase())
}

/// A person as simulated GitHub knows them. The simulated token carries the whole person, so
/// every GitHub question asked with that token, in a request or in a queued job, gets the same
/// answer without shared state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SimulatedPerson {
    pub login: String,
    pub member: bool,
    #[serde(default)]
    pub repositories: BTreeMap<Repository, RepositoryAccess>,
    /// The id of a repository that does not have the one its name gives. Two sign-ins that give
    /// two names one id are a rename; one name with two ids is a new repository under an old name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repository_ids: BTreeMap<Repository, u64>,
    /// When a repository was created, for one that is not as old as [`CREATED_LONG_AGO`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repository_created: BTreeMap<Repository, Timestamp>,
    #[serde(default)]
    pub issues: BTreeSet<(Repository, u64)>,
    /// Numbers that are pull requests. GitHub's issues API lists them as issues too.
    #[serde(default)]
    pub pulls: BTreeSet<(Repository, u64)>,
    /// Pull requests whose head branch is in another repository.
    #[serde(default)]
    pub forks: BTreeSet<(Repository, u64)>,
    /// The `kitchen-setup.toml` of every repository the person can read, on every branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kitchen_setup: Option<String>,
    /// Repositories whose default branch takes a push without a reviewed pull request. Every
    /// other one's default branch, `main`, has a ruleset that asks for one.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub unreviewed: BTreeSet<Repository>,
    /// Issues and pull requests that are closed. Every other one is open.
    #[serde(default)]
    pub closed: BTreeSet<(Repository, u64)>,
    /// Pull requests that were merged.
    #[serde(default)]
    pub merged: BTreeSet<(Repository, u64)>,
    /// A pull request's head branch, for one that is not `simulated/<number>`. An issue's Box
    /// finds the pull request opened from its branch by it.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub heads: BTreeSet<(Repository, u64, String)>,
    /// Pull requests that are drafts.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub drafts: BTreeSet<(Repository, u64)>,
    /// Pull requests whose checks failed, or still run. The others' checks passed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub failing: BTreeSet<(Repository, u64)>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pending: BTreeSet<(Repository, u64)>,
    /// Pull requests a reviewer approved, or asked changes of. The others wait for a review.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub approved: BTreeSet<(Repository, u64)>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub changes_requested: BTreeSet<(Repository, u64)>,
    /// Pull requests that conflict with their base branch.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub conflicts: BTreeSet<(Repository, u64)>,
    /// Owners, in lower case, where the Kitchen's GitHub App is not installed. Simulated GitHub's
    /// App is installed on every other owner (#407).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub uninstalled: BTreeSet<String>,
    /// Repositories that are forks, each with the repository it is a fork of (#458).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub forked: BTreeMap<Repository, Repository>,
    /// Repositories that are private (ADR-0008, decision 28). Every other one is public.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub private: BTreeSet<Repository>,
    /// Repositories with no branch and no tag. Every other one has `main`, unless a simulated
    /// Keep noted what it would have pushed ([`note_refs`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub empty: BTreeSet<Repository>,
}

/// When simulated GitHub says a repository was created, unless a sign-in says otherwise: before
/// the Kitchen stored any secret, so the repository is older than every value.
pub const CREATED_LONG_AGO: &str = "2008-01-01T00:00:00Z";

impl SimulatedPerson {
    /// The same ID the Auth App's simulated GitHub gives the login, so one simulated person is
    /// one GitHub account across Sandcastle.
    pub fn id(&self) -> u64 {
        let sum = Sha256::digest(format!("sandcastle-simulated-github:{}", self.login));
        let mut first = [0; 8];
        first.copy_from_slice(&sum[..8]);

        u64::from_be_bytes(first) >> 1
    }

    pub fn person(&self) -> Person {
        Person {
            id: self.id(),
            login: self.login.clone(),
            name: None,
            avatar_url: None,
        }
    }

    pub fn token(&self) -> laravel::Result<Token> {
        Ok(Token {
            access: format!("{ACCESS_PREFIX}{}", serde_json::to_string(self)?),
            refresh: Some(SIMULATED_REFRESH_TOKEN.to_owned()),
            expires_at: Some(Timestamp::from(laravel::now()) + 8.hours()),
            scopes: Vec::new(),
        })
    }

    pub(super) fn from_token(token: &Token) -> Option<Self> {
        let person = token.access.strip_prefix(ACCESS_PREFIX)?;

        serde_json::from_str(person).ok()
    }

    pub(super) fn access(&self, repository: &Repository) -> RepositoryAccess {
        self.repositories
            .get(repository)
            .copied()
            .unwrap_or(RepositoryAccess::None)
    }

    /// Whether the Kitchen's App is installed where the repository is.
    pub(super) fn app_installed(&self, repository: &Repository) -> bool {
        !self.uninstalled.contains(&repository.owner().to_ascii_lowercase())
    }

    /// What `asked` is, by [`forked`](Self::forked) and the repositories the person can see.
    pub(super) fn same_name(&self, asked: &Repository, upstream: &Repository) -> SameName {
        let fork = self.forked.iter().find(|(fork, _)| fork.same_as(asked));
        match fork {
            Some((fork, parent)) if parent.same_as(upstream) => SameName::Fork(fork.clone()),
            Some(_) => SameName::Other,
            None if self.access(asked) >= RepositoryAccess::Read => SameName::Other,
            None => SameName::Nothing,
        }
    }

    /// The repository of this name, when the person can see it.
    pub fn resolve(&self, repository: &Repository) -> Option<(ResolvedRepository, RepositoryAccess)> {
        let access = self.access(repository);

        (access >= RepositoryAccess::Read).then(|| (self.named(repository), access))
    }

    /// The repository of this name as the Kitchen's App sees it, whoever can read it. Without an
    /// id of its own it has the one its lower-case name gives, the same at every sign-in and for
    /// every person.
    pub fn named(&self, repository: &Repository) -> ResolvedRepository {
        let id = self.repository_ids.get(repository).copied().unwrap_or_else(|| {
            let name = repository.to_string().to_ascii_lowercase();
            let sum = Sha256::digest(format!("sandcastle-simulated-github-repository:{name}"));
            let mut first = [0; 8];
            first.copy_from_slice(&sum[..8]);

            u64::from_be_bytes(first) >> 1
        });
        let created_at = self
            .repository_created
            .get(repository)
            .copied()
            .unwrap_or_else(|| CREATED_LONG_AGO.parse().expect("a timestamp"));

        ResolvedRepository {
            id,
            repository: repository.clone(),
            created_at,
            private: self.private.iter().any(|private| private.same_as(repository)),
        }
    }

    /// The repository with GitHub's id `id` among those the person or the sign-in names, as
    /// `GET /repositories/{id}` answers the Kitchen's App.
    pub fn by_id(&self, id: u64) -> Option<ResolvedRepository> {
        self.repositories
            .keys()
            .chain(self.repository_ids.keys())
            .map(|repository| self.named(repository))
            .find(|resolved| resolved.id == id)
    }

    /// Whether the sign-in said the repository has no ref.
    pub fn is_empty_repository(&self, repository: &Repository) -> bool {
        self.empty.iter().any(|empty| empty.same_as(repository))
    }

    pub(super) fn file(&self, repository: &Repository, name: &str) -> Option<String> {
        if name != "kitchen-setup.toml" || self.access(repository) < RepositoryAccess::Read {
            return None;
        }

        self.kitchen_setup.clone()
    }

    pub(super) fn issue(&self, repository: &Repository, number: u64) -> Option<Issue> {
        if self.access(repository) < RepositoryAccess::Read {
            return None;
        }
        let key = (repository.clone(), number);
        let is_pull_request = self.pulls.contains(&key);
        if !is_pull_request && !self.issues.contains(&key) {
            return None;
        }

        Some(Issue {
            title: format!(
                "Simulated {} {number}",
                if is_pull_request { "pull request" } else { "issue" }
            ),
            is_pull_request,
            state: if is_pull_request && self.merged.contains(&key) {
                IssueState::Merged
            } else if self.closed.contains(&key) {
                IssueState::Closed
            } else {
                IssueState::Open
            },
        })
    }

    pub(super) fn pull_request(&self, repository: &Repository, number: u64) -> Option<PullRequest> {
        let key = (repository.clone(), number);
        if self.access(repository) < RepositoryAccess::Read || !self.pulls.contains(&key) {
            return None;
        }

        Some(PullRequest {
            title: format!("Simulated pull request {number}"),
            head_branch: self.head_branch(repository, number),
            from_fork: self.forks.contains(&key),
        })
    }

    fn head_branch(&self, repository: &Repository, number: u64) -> String {
        self.heads
            .iter()
            .find(|(named, pull, _)| named == repository && *pull == number)
            .map_or_else(|| format!("simulated/{number}"), |(_, _, branch)| branch.clone())
    }

    pub(super) fn pull(&self, repository: &Repository, number: u64) -> Option<PullAnswer> {
        let key = (repository.clone(), number);
        if self.access(repository) < RepositoryAccess::Read || !self.pulls.contains(&key) {
            return None;
        }
        let merged = self.merged.contains(&key);
        let closed = merged || self.closed.contains(&key);
        let conflicts = self.conflicts.contains(&key);
        let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();

        Some(PullAnswer {
            number,
            html_url: format!("{web}/{repository}/pull/{number}"),
            title: format!("Simulated pull request {number}"),
            draft: self.drafts.contains(&key),
            state: if closed { "closed" } else { "open" }.to_owned(),
            merged_at: merged.then(|| "2026-01-01T00:00:00Z".to_owned()),
            mergeable: (!closed).then_some(!conflicts),
            mergeable_state: (!closed).then(|| if conflicts { "dirty" } else { "clean" }.to_owned()),
            head: Head {
                sha: format!("{number:040x}"),
                label: Some(format!(
                    "{}:{}",
                    repository.owner(),
                    self.head_branch(repository, number)
                )),
            },
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            additions: Some(10 * i64::try_from(number).unwrap_or_default()),
            deletions: Some(0),
        })
    }

    /// The pull requests whose head is `head` (`owner:branch`), or all of them, newest first.
    pub(super) fn pulls(&self, repository: &Repository, head: Option<&str>) -> Vec<PullAnswer> {
        let mut pulls: Vec<PullAnswer> = self
            .pulls
            .iter()
            .filter(|(named, _)| named == repository)
            .filter_map(|(_, number)| self.pull(repository, *number))
            .filter(|pull| head.is_none() || pull.head.label.as_deref() == head)
            .collect();
        pulls.sort_by_key(|pull| std::cmp::Reverse(pull.number));
        pulls
    }

    /// The checks on the head commit of the pull request whose number the commit's name gives.
    pub(super) fn checks(&self, repository: &Repository, sha: &str) -> CheckAnswer {
        let Some(number) = u64::from_str_radix(sha, 16).ok() else {
            return CheckAnswer::default();
        };
        let key = (repository.clone(), number);
        let (status, conclusion) = if self.failing.contains(&key) {
            ("completed", Some("failure"))
        } else if self.pending.contains(&key) {
            ("in_progress", None)
        } else {
            ("completed", Some("success"))
        };

        CheckAnswer {
            statuses: Vec::new(),
            runs: vec![CheckRun {
                status: status.to_owned(),
                conclusion: conclusion.map(str::to_owned),
            }],
        }
    }

    pub(super) fn reviews(&self, repository: &Repository, number: u64) -> Vec<ReviewAnswer> {
        let key = (repository.clone(), number);
        let state = if self.changes_requested.contains(&key) {
            "CHANGES_REQUESTED"
        } else if self.approved.contains(&key) {
            "APPROVED"
        } else {
            return Vec::new();
        };

        vec![ReviewAnswer {
            reviewer: "simulated-reviewer".to_owned(),
            state: state.to_owned(),
        }]
    }

    /// The default branch as the Kitchen's App reads it, whoever can read the repository.
    pub fn default_branch_for_app(&self, repository: &Repository) -> super::DefaultBranch {
        super::DefaultBranch {
            name: "main".to_owned(),
            reviewed: !self.unreviewed.iter().any(|named| named.same_as(repository)),
        }
    }

    pub(super) fn default_branch(&self, repository: &Repository) -> Option<String> {
        (self.access(repository) >= RepositoryAccess::Read).then(|| "main".to_owned())
    }

    pub(super) fn state(&self, repository: &Repository, number: u64) -> Option<TargetState> {
        self.issue(repository, number)?;
        let key = (repository.clone(), number);

        Some(if self.merged.contains(&key) {
            TargetState::Merged
        } else if self.closed.contains(&key) {
            TargetState::Closed
        } else {
            TargetState::Open
        })
    }
}
