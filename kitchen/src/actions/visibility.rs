//! Who sees a Box, a job and its log: its launcher, and anyone GitHub lets read its repository.
//! Who reaches a Box: its launcher, and anyone GitHub lets write to its repository. What GitHub
//! says is asked live with the person's token, once per repository and request.
//!
//! Each live answer is also stored, per person and repository ([`stored`]), for a
//! launcher's own Box alone (#567): while the launcher's last answer is a refusal, of any age, nothing GitHub
//! said of the Box is shown, nor the title and issue state the Kitchen recorded, until a newer
//! live ask with the launcher's token allows them again. Every row of a list, `find_box`, `access`
//! and the ways onto a Box ask GitHub live.

use std::collections::HashMap;

use laravel::auth::social::Token;
use laravel::cache;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::actions::boxes::{self, Access, Audience};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, Repository, RepositoryAccess};
use crate::models::{BoxRecord, User};

const STORE: &str = "database";
/// The line a list shows when it hid rows because GitHub did not answer about their repository.
pub const GITHUB_DID_NOT_ANSWER: &str =
    "GitHub did not answer, so what other people launched in some repositories is not shown.";
/// How long an answer is stored: a refusal holds until a newer answer, so it outlives any idle
/// stretch of a launcher's Dashboard.
const STORED_DAYS: i64 = 7;

/// GitHub's last answer to what a person may do with a repository.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Stored {
    pub access: RepositoryAccess,
    pub at: Timestamp,
}

impl Stored {
    /// GitHub refused the person the repository. A refusal counts whatever its age.
    pub fn refuses(&self) -> bool {
        self.access < RepositoryAccess::Read
    }
}

/// The signed-in person, asking what they may see. The token is read from its source only when a
/// question needs GitHub, so a launcher sees their own Boxes and jobs without one.
pub struct Viewer<'a> {
    source: GitHubSource<'a>,
    pub user: &'a User,
    token: Option<Token>,
    /// The token is the one given, or none: the source is never read.
    held: bool,
    answers: HashMap<String, RepositoryAccess>,
    /// GitHub is never asked: a repository without an answer is [`NotAnswered`].
    answered_only: bool,
    unanswered: Vec<String>,
}

/// GitHub gave the Dashboard's stream no answer for the repository that still counts (#567).
#[derive(Debug, thiserror::Error)]
#[error("GitHub has not answered lately what the person may do with the repository")]
pub struct NotAnswered;

impl<'a> Viewer<'a> {
    pub fn new(source: GitHubSource<'a>, user: &'a User) -> Self {
        Self {
            source,
            user,
            token: None,
            held: false,
            answers: HashMap::new(),
            answered_only: false,
            unanswered: Vec::new(),
        }
    }

    /// A viewer that asks with a token the caller holds already; its source is never read.
    pub fn with_token(token: Token, user: &'a User) -> Self {
        Self::held(Some(token), user)
    }

    /// A viewer with the token a session held when it was read again, if any (#567). Without one
    /// it is [`GitHubTokenNeeded`], as for a request of that session.
    pub fn held(token: Option<Token>, user: &'a User) -> Self {
        Self {
            token,
            held: true,
            ..Self::new(GitHubSource::Mcp, user)
        }
    }

    /// A viewer that knows GitHub's answers already and asks nothing: the Dashboard's stream asks
    /// each repository on its own and decides with the answers that still count (#567). A
    /// repository it has none for is GitHub not answering, which [`Self::lists`] hides.
    pub fn answered(token: Option<Token>, user: &'a User, answers: HashMap<String, RepositoryAccess>) -> Self {
        Self {
            answers,
            answered_only: true,
            ..Self::held(token, user)
        }
    }

    /// [`Self::access`] for a row of a list: the row is shown when the answer
    /// [`Access::can_see`]. A GitHub that fails to answer hides the row, and
    /// [`Self::github_error`] says so, where `access` would fail the whole page. The repository
    /// is not asked about again in this request. A missing token is still [`GitHubTokenNeeded`],
    /// and an error is never an allow.
    pub async fn lists(
        &mut self,
        launcher: u64,
        audience: Audience,
        repository: &Repository,
    ) -> laravel::Result<Access> {
        let key = answer_key(repository);
        if launcher != self.user.id && self.unanswered.contains(&key) {
            return Ok(Access::None);
        }
        match self.access(launcher, audience, repository).await {
            Err(error) if !error.is::<GitHubTokenNeeded>() => {
                self.unanswered.push(key);
                Ok(Access::None)
            }
            answer => answer,
        }
    }

    /// The line a list shows when [`Self::lists`] hid rows because GitHub failed to answer.
    pub fn github_error(&self) -> Option<&'static str> {
        (!self.unanswered.is_empty()).then_some(GITHUB_DID_NOT_ANSWER)
    }

    /// What the person may do with what `launcher` launched or started in `repository`, which
    /// is for `audience`.
    pub async fn access(
        &mut self,
        launcher: u64,
        audience: Audience,
        repository: &Repository,
    ) -> laravel::Result<Access> {
        let user = self.user;

        boxes::decide(user, launcher, audience, self.repository_access(repository)).await
    }

    /// Whether the person sees what `launcher` launched or started in `repository`.
    pub async fn sees(&mut self, launcher: u64, audience: Audience, repository: &Repository) -> laravel::Result<bool> {
        Ok(self.access(launcher, audience, repository).await?.can_see())
    }

    /// The record of a Box the person sees. A Box they do not see is no Box: a `404`. A way onto
    /// a Box asks `actions::reach::find_box`.
    pub async fn find_box(&mut self, machine: &str) -> laravel::Result<BoxRecord> {
        let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
            .await?
            .or_abort(404)?;
        if !self
            .sees(record.user_id, record.audience(), &record.target()?.repository)
            .await?
        {
            return Err(laravel::abort(404));
        }

        Ok(record)
    }

    pub async fn can_read(&mut self, repository: &Repository) -> laravel::Result<bool> {
        Ok(self.repository_access(repository).await? >= RepositoryAccess::Read)
    }

    async fn repository_access(&mut self, repository: &Repository) -> laravel::Result<RepositoryAccess> {
        // GitHub compares owner and name without case.
        let key = answer_key(repository);
        if let Some(known) = self.answers.get(&key) {
            return Ok(*known);
        }
        if self.answered_only {
            return Err(NotAnswered.into());
        }
        let answer = github::repository_access(self.token().await?, repository).await?;
        if let Err(error) = store(self.user.id, repository, answer).await {
            tracing::warn!(%repository, %error, "a repository access was not stored");
        }
        self.answers.insert(key, answer);

        Ok(answer)
    }

    /// The person's GitHub token. Without one it fails with [`GitHubTokenNeeded`], which sends a
    /// browser through GitHub and back, and answers `sc` with a `428`.
    pub async fn token(&mut self) -> laravel::Result<&Token> {
        let token = match self.token.take() {
            Some(token) => token,
            None if self.held => return Err(GitHubTokenNeeded.into()),
            None => self.source.token(self.user).await?,
        };

        Ok(&*self.token.insert(token))
    }
}

/// How a repository is named in the answers: GitHub compares owner and name without case.
pub fn answer_key(repository: &Repository) -> String {
    repository.to_string().to_ascii_lowercase()
}

fn stored_key(user_id: u64, repository: &Repository) -> String {
    format!("repository-access:{user_id}:{}", answer_key(repository))
}

/// Keeps GitHub's answer to what the person may do with the repository, which a live ask just
/// gave with their token. It replaces the answer stored before, a refusal among them.
pub async fn store(user_id: u64, repository: &Repository, access: RepositoryAccess) -> laravel::Result<()> {
    let stored = Stored {
        access,
        at: Timestamp::from(laravel::now()),
    };
    cache::store(STORE)?
        .put(&stored_key(user_id, repository), &stored, STORED_DAYS.days())
        .await
}

/// GitHub's last answer for the person and repository, of any age. GitHub is not asked.
pub async fn stored(user_id: u64, repository: &Repository) -> laravel::Result<Option<Stored>> {
    Ok(cache::store(STORE)?
        .get(&stored_key(user_id, repository))
        .await
        .unwrap_or(None))
}

/// [`stored`] for each of `repositories`, in their order, from one read of the cache.
pub async fn stored_all(user_id: u64, repositories: &[Repository]) -> laravel::Result<Vec<Option<Stored>>> {
    if repositories.is_empty() {
        return Ok(Vec::new());
    }
    let keys = repositories.iter().map(|repository| stored_key(user_id, repository));
    Ok(each(cache::store(STORE)?.many(keys).await, repositories.len()))
}

/// The values of a read of many keys, each `None` that is missing or of another shape, as a read
/// of one key answers: an answer from before a deploy is no answer, and hides no other.
pub(crate) fn each<T: DeserializeOwned>(
    read: laravel::Result<Vec<Option<serde_json::Value>>>,
    keys: usize,
) -> Vec<Option<T>> {
    match read {
        Ok(values) => values
            .into_iter()
            .map(|value| value.and_then(|value| serde_json::from_value(value).ok()))
            .collect(),
        Err(_) => (0..keys).map(|_| None).collect(),
    }
}

/// Whether GitHub's last answer for the person and repository refused them the repository,
/// however long ago. A missing answer is no refusal.
pub async fn denied(user_id: u64, repository: &Repository) -> laravel::Result<bool> {
    Ok(stored(user_id, repository)
        .await?
        .is_some_and(|stored| stored.refuses()))
}
