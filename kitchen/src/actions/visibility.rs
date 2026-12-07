//! Who sees a Box, a job and its log: its launcher, and anyone GitHub lets read its repository.
//! Who reaches a Box: its launcher, and anyone GitHub lets write to its repository. What GitHub
//! says is asked live with the person's token, once per repository and request.

use std::collections::HashMap;

use laravel::auth::social::Token;
use laravel::prelude::*;

use crate::actions::boxes::{self, Access};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, Repository, RepositoryAccess};
use crate::models::{BoxRecord, User};

/// The signed-in person, asking what they may see. The token is read from its source only when a
/// question needs GitHub, so a launcher sees their own Boxes and jobs without one.
pub struct Viewer<'a> {
    source: GitHubSource<'a>,
    pub user: &'a User,
    token: Option<Token>,
    answers: HashMap<String, RepositoryAccess>,
    unanswered: Vec<String>,
}

impl<'a> Viewer<'a> {
    pub fn new(source: GitHubSource<'a>, user: &'a User) -> Self {
        Self {
            source,
            user,
            token: None,
            answers: HashMap::new(),
            unanswered: Vec::new(),
        }
    }

    /// [`Self::access`] for a row of a list: the row is shown when the answer
    /// [`Access::can_see`]. A GitHub that fails to answer hides the row, and
    /// [`Self::github_error`] says so, where `access` would fail the whole page. The repository
    /// is not asked about again in this request. A missing token is still [`GitHubTokenNeeded`],
    /// and an error is never an allow.
    pub async fn lists(&mut self, launcher: u64, repository: &Repository) -> laravel::Result<Access> {
        let key = repository.to_string().to_ascii_lowercase();
        if launcher != self.user.id && self.unanswered.contains(&key) {
            return Ok(Access::None);
        }
        match self.access(launcher, repository).await {
            Err(error) if !error.is::<GitHubTokenNeeded>() => {
                self.unanswered.push(key);
                Ok(Access::None)
            }
            answer => answer,
        }
    }

    /// The line a list shows when [`Self::lists`] hid rows because GitHub failed to answer.
    pub fn github_error(&self) -> Option<&'static str> {
        (!self.unanswered.is_empty())
            .then_some("GitHub did not answer, so what other people launched in some repositories is not shown.")
    }

    /// What the person may do with what `launcher` launched or started in `repository`.
    pub async fn access(&mut self, launcher: u64, repository: &Repository) -> laravel::Result<Access> {
        let user = self.user;

        boxes::decide(user, launcher, self.repository_access(repository)).await
    }

    /// Whether the person sees what `launcher` launched or started in `repository`.
    pub async fn sees(&mut self, launcher: u64, repository: &Repository) -> laravel::Result<bool> {
        Ok(self.access(launcher, repository).await?.can_see())
    }

    /// The record of a Box the person sees. A Box they do not see is no Box: a `404`.
    pub async fn find_box(&mut self, machine: &str) -> laravel::Result<BoxRecord> {
        self.find_box_where(machine, Access::can_see).await
    }

    /// The record of a Box the person reaches, for `sc`: the `CliTokens` guard asked about the
    /// membership already. A page in the browser asks `actions::reach::find_box`. To a person who
    /// only sees the Box, a way into it is no Box: a `404`.
    pub async fn find_reachable_box(&mut self, machine: &str) -> laravel::Result<BoxRecord> {
        self.find_box_where(machine, Access::can_reach).await
    }

    async fn find_box_where(&mut self, machine: &str, allowed: fn(Access) -> bool) -> laravel::Result<BoxRecord> {
        let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
            .await?
            .or_abort(404)?;
        if !allowed(self.access(record.user_id, &record.target()?.repository).await?) {
            return Err(laravel::abort(404));
        }

        Ok(record)
    }

    pub async fn can_read(&mut self, repository: &Repository) -> laravel::Result<bool> {
        Ok(self.repository_access(repository).await? >= RepositoryAccess::Read)
    }

    async fn repository_access(&mut self, repository: &Repository) -> laravel::Result<RepositoryAccess> {
        // GitHub compares owner and name without case.
        let key = repository.to_string().to_ascii_lowercase();
        if let Some(known) = self.answers.get(&key) {
            return Ok(*known);
        }
        let answer = github::repository_access(self.token().await?, repository).await?;
        self.answers.insert(key, answer);

        Ok(answer)
    }

    /// The person's GitHub token. Without one it fails with [`GitHubTokenNeeded`], which sends a
    /// browser through GitHub and back, and answers `sc` with a `428`.
    pub async fn token(&mut self) -> laravel::Result<&Token> {
        let token = match self.token.take() {
            Some(token) => token,
            None => self.source.token(self.user).await?,
        };

        Ok(&*self.token.insert(token))
    }
}
