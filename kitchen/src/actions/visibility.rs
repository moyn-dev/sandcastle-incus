//! Who sees a Box, a job and its log: its launcher, and anyone GitHub lets read its repository.
//! Read access is asked live with the person's token, once per repository and request.

use std::collections::HashMap;

use laravel::auth::social::Token;
use laravel::prelude::*;

use crate::actions::boxes;
use crate::actions::github::{self, GitHubTokenNeeded, Repository};
use crate::models::{BoxRecord, User};

/// The signed-in person, asking what they may see. The token is taken from the session only when
/// a question needs GitHub, so a launcher sees their own Boxes and jobs without one.
pub struct Viewer<'a> {
    session: &'a Session,
    pub user: &'a User,
    token: Option<Token>,
    readable: HashMap<String, bool>,
    unanswered: Vec<String>,
}

impl<'a> Viewer<'a> {
    pub fn new(session: &'a Session, user: &'a User) -> Self {
        Self {
            session,
            user,
            token: None,
            readable: HashMap::new(),
            unanswered: Vec::new(),
        }
    }

    /// [`Self::sees`] for a row of a list. A GitHub that fails to answer hides the row, and
    /// [`Self::github_error`] says so, where `sees` would fail the whole page. The repository is
    /// not asked about again in this request. A missing token is still [`GitHubTokenNeeded`], and
    /// an error is never an allow.
    pub async fn lists(&mut self, launcher: u64, repository: &Repository) -> laravel::Result<bool> {
        let key = repository.to_string().to_ascii_lowercase();
        if launcher != self.user.id && self.unanswered.contains(&key) {
            return Ok(false);
        }
        match self.sees(launcher, repository).await {
            Err(error) if !error.is::<GitHubTokenNeeded>() => {
                self.unanswered.push(key);
                Ok(false)
            }
            answer => answer,
        }
    }

    /// The line a list shows when [`Self::lists`] hid rows because GitHub failed to answer.
    pub fn github_error(&self) -> Option<&'static str> {
        (!self.unanswered.is_empty())
            .then_some("GitHub did not answer, so what other people launched in some repositories is not shown.")
    }

    /// Whether the person sees what `launcher` launched or started in `repository`.
    pub async fn sees(&mut self, launcher: u64, repository: &Repository) -> laravel::Result<bool> {
        let user = self.user;

        Ok(boxes::decide(user, launcher, self.can_read(repository))
            .await?
            .can_see())
    }

    /// The record of a Box the person sees. A Box they do not see is no Box: a `404`.
    pub async fn find_box(&mut self, machine: &str) -> laravel::Result<BoxRecord> {
        let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
            .await?
            .or_abort(404)?;
        if !self.sees(record.user_id, &record.target()?.repository).await? {
            return Err(laravel::abort(404));
        }

        Ok(record)
    }

    pub async fn can_read(&mut self, repository: &Repository) -> laravel::Result<bool> {
        // GitHub compares owner and name without case.
        let key = repository.to_string().to_ascii_lowercase();
        if let Some(known) = self.readable.get(&key) {
            return Ok(*known);
        }
        let readable = github::can_read(self.token()?, repository).await?;
        self.readable.insert(key, readable);

        Ok(readable)
    }

    /// The person's GitHub token. Without one it fails with [`GitHubTokenNeeded`], which sends a
    /// browser through GitHub and back.
    pub fn token(&mut self) -> Result<&Token, GitHubTokenNeeded> {
        let token = match self.token.take() {
            Some(token) => token,
            None => github::token(self.session, self.user)?,
        };

        Ok(&*self.token.insert(token))
    }
}
