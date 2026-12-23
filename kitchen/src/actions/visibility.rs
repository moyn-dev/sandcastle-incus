//! Who sees a Box, a job and its log: its launcher, and anyone GitHub lets read its repository.
//! Who reaches a Box: its launcher, and anyone GitHub lets write to its repository. What GitHub
//! says is asked live with the person's token, once per repository and request.
//!
//! Each live answer is also stored, per person and repository, for counts alone
//! ([`Viewer::counting`]): a count on every page must not wait for GitHub. **Only a count reads
//! a stored answer.** Every row of a list, `find_box`, `access` and the ways onto a Box ask
//! GitHub live, so that a person whose access is gone sees nothing more than a number that is
//! off for five minutes at most.

use std::collections::HashMap;

use laravel::auth::social::Token;
use laravel::cache;
use laravel::prelude::*;
use laravel::task;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::boxes::{self, Access, Audience};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, Repository, RepositoryAccess};
use crate::models::{BoxRecord, User};

const STORE: &str = "database";
/// A stored answer older than this is asked again behind the count that reads it.
const STORED_FRESH_SECONDS: i64 = 60;
/// A stored answer older than this counts nothing, so a GitHub that keeps failing never lets an
/// old allow count: it is the web terminal's `GITHUB_TOLERANCE`, as far behind GitHub as the
/// Kitchen lets anything be.
const STORED_USABLE_SECONDS: i64 = 5 * 60;

/// GitHub's last answer to what a person may do with a repository.
#[derive(Debug, Serialize, Deserialize)]
struct Stored {
    access: RepositoryAccess,
    at: Timestamp,
}

/// A count found no stored answer for a repository younger than five minutes: the count is not
/// known, and no Box is counted on a guess.
#[derive(Debug, thiserror::Error)]
#[error("GitHub has not said yet what the person may do with the repository")]
pub struct NotKnownYet;

/// The signed-in person, asking what they may see. The token is read from its source only when a
/// question needs GitHub, so a launcher sees their own Boxes and jobs without one.
pub struct Viewer<'a> {
    source: GitHubSource<'a>,
    pub user: &'a User,
    token: Option<Token>,
    answers: HashMap<String, RepositoryAccess>,
    unanswered: Vec<String>,
    counting: bool,
}

impl<'a> Viewer<'a> {
    pub fn new(source: GitHubSource<'a>, user: &'a User) -> Self {
        Self {
            source,
            user,
            token: None,
            answers: HashMap::new(),
            unanswered: Vec::new(),
            counting: false,
        }
    }

    /// A viewer that asks with a token the caller holds already; its source is never read.
    pub fn with_token(token: Token, user: &'a User) -> Self {
        Self {
            token: Some(token),
            ..Self::new(GitHubSource::Mcp, user)
        }
    }

    /// A viewer for a count, which waits for no GitHub: it reads the answers GitHub last gave
    /// the person, and asks again behind the count for one that is missing or older than a
    /// minute. A missing answer, or one older than five minutes, is [`NotKnownYet`], which
    /// [`Self::lists`] takes as GitHub not answering. It still needs the person's token. Never use it for what a page shows of a Box.
    pub fn counting(source: GitHubSource<'a>, user: &'a User) -> Self {
        Self {
            counting: true,
            ..Self::new(source, user)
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
        let answer = if self.counting {
            self.stored_access(repository, &key).await?
        } else {
            let answer = github::repository_access(self.token().await?, repository).await?;
            if let Err(error) = store(self.user.id, &key, answer).await {
                tracing::warn!(%repository, %error, "a repository access was not stored for counts");
            }
            answer
        };
        self.answers.insert(key, answer);

        Ok(answer)
    }

    async fn stored_access(&mut self, repository: &Repository, key: &str) -> laravel::Result<RepositoryAccess> {
        let user_id = self.user.id;
        let stored: Option<Stored> = cache::store(STORE)?
            .get(&stored_key(user_id, key))
            .await
            .unwrap_or(None);
        // A count needs the token a live answer would: without one it counts the person's own.
        let token = self.token().await?;
        let age = stored.as_ref().map(|stored| seconds_since(stored.at));
        if age.is_none_or(|age| age >= STORED_FRESH_SECONDS) {
            refresh_behind(user_id, token.clone(), repository.clone(), key.to_owned()).await?;
        }

        match (stored, age) {
            (Some(stored), Some(age)) if age < STORED_USABLE_SECONDS => Ok(stored.access),
            _ => Err(NotKnownYet.into()),
        }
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

fn stored_key(user_id: u64, repository: &str) -> String {
    format!("repository-access:{user_id}:{repository}")
}

fn seconds_since(at: Timestamp) -> i64 {
    Timestamp::from(laravel::now()).duration_since(at).as_secs()
}

async fn store(user_id: u64, key: &str, access: RepositoryAccess) -> laravel::Result<()> {
    let stored = Stored {
        access,
        at: Timestamp::from(laravel::now()),
    };
    cache::store(STORE)?
        .put(&stored_key(user_id, key), &stored, STORED_USABLE_SECONDS.seconds())
        .await
}

/// Asks GitHub in the background and stores the answer. One ask per person and repository runs
/// at a time, across the Kitchen's processes.
async fn refresh_behind(user_id: u64, token: Token, repository: Repository, key: String) -> laravel::Result<()> {
    let claim = format!("{}:refreshing", stored_key(user_id, &key));
    if !cache::store(STORE)?.add(&claim, true, 30.seconds()).await? {
        return Ok(());
    }
    task::background(async move {
        match github::repository_access(&token, &repository).await {
            Ok(access) => store(user_id, &key, access).await?,
            Err(error) => tracing::info!(%repository, %error, "a stored repository access was not asked again"),
        }
        cache::store(STORE)?.forget(&claim).await?;
        Ok(())
    })
}
