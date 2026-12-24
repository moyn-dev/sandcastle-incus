//! Who sees a Box, a job and its log: its launcher, and anyone GitHub lets read its repository.
//! Who reaches a Box: its launcher, and anyone GitHub lets write to its repository. What GitHub
//! says is asked live with the person's token, once per repository and request.
//!
//! Each live answer is also stored, per person and repository ([`stored`]), for a
//! launcher's own Box alone: its cached GitHub fields are shown while the launcher's last answer
//! is an allow younger than five minutes (#567), and while it is a refusal younger than that, the
//! title and issue state the Kitchen recorded are hidden too. Every row of a list, `find_box`, `access` and
//! the ways onto a Box ask GitHub live.

use std::collections::HashMap;

use laravel::auth::social::Token;
use laravel::cache;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::boxes::{self, Access, Audience};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, Repository, RepositoryAccess};
use crate::models::{BoxRecord, User};

const STORE: &str = "database";
/// A stored answer older than this shows nothing: it is the web terminal's `GITHUB_TOLERANCE`, as
/// far behind GitHub as the Kitchen lets anything be.
const STORED_USABLE_SECONDS: i64 = 5 * 60;

/// GitHub's last answer to what a person may do with a repository.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Stored {
    pub access: RepositoryAccess,
    pub at: Timestamp,
}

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

    /// A viewer that asks with a token the caller holds already; its source is never read.
    pub fn with_token(token: Token, user: &'a User) -> Self {
        Self {
            token: Some(token),
            ..Self::new(GitHubSource::Mcp, user)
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
        let key = repository.to_string().to_ascii_lowercase();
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
        (!self.unanswered.is_empty())
            .then_some("GitHub did not answer, so what other people launched in some repositories is not shown.")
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
        let key = repository.to_string().to_ascii_lowercase();
        if let Some(known) = self.answers.get(&key) {
            return Ok(*known);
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
            None => self.source.token(self.user).await?,
        };

        Ok(&*self.token.insert(token))
    }
}

fn stored_key(user_id: u64, repository: &Repository) -> String {
    format!(
        "repository-access:{user_id}:{}",
        repository.to_string().to_ascii_lowercase()
    )
}

/// Keeps GitHub's answer to what the person may do with the repository, which a live ask just
/// gave.
pub async fn store(user_id: u64, repository: &Repository, access: RepositoryAccess) -> laravel::Result<()> {
    let stored = Stored {
        access,
        at: Timestamp::from(laravel::now()),
    };
    cache::store(STORE)?
        .put(
            &stored_key(user_id, repository),
            &stored,
            STORED_USABLE_SECONDS.seconds(),
        )
        .await
}

/// GitHub's last answer for the person and repository while it is younger than five minutes.
/// GitHub is not asked.
pub async fn stored(user_id: u64, repository: &Repository) -> laravel::Result<Option<Stored>> {
    let stored: Option<Stored> = cache::store(STORE)?
        .get(&stored_key(user_id, repository))
        .await
        .unwrap_or(None);

    Ok(stored
        .filter(|stored| Timestamp::from(laravel::now()).duration_since(stored.at).as_secs() < STORED_USABLE_SECONDS))
}

/// Whether GitHub's last answer for the person and repository, younger than five minutes, refused
/// them the repository. A missing or older answer is no refusal.
pub async fn denied(user_id: u64, repository: &Repository) -> laravel::Result<bool> {
    Ok(stored(user_id, repository)
        .await?
        .is_some_and(|stored| stored.access < RepositoryAccess::Read))
}
