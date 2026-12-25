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
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::actions::boxes::{self, Access, Audience};
use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, Repository, RepositoryAccess};
use crate::models::{BoxRecord, User};

const STORE: &str = "database";
/// How long an answer is stored: a refusal holds until a newer answer, so it outlives any idle
/// stretch of a launcher's Dashboard.
const STORED_DAYS: i64 = 7;
/// How long one write of an answer holds its lock at most, and how long another waits for it.
const WRITING_SECONDS: i64 = 10;

/// GitHub's last answer to what a person may do with a repository.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Stored {
    pub access: RepositoryAccess,
    /// When GitHub's answer was stored. A refusal's retry and an allow's age count from it.
    pub at: Timestamp,
    /// When the ask that gave it started, which orders answers: an answer from an earlier ask
    /// never replaces it. An answer stored before it was kept is ordered by `at`.
    #[serde(default)]
    pub asked: Option<Timestamp>,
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
    unanswered: Vec<String>,
}

impl<'a> Viewer<'a> {
    pub fn new(source: GitHubSource<'a>, user: &'a User) -> Self {
        Self {
            source,
            user,
            token: None,
            held: false,
            answers: HashMap::new(),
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
        // The time is taken once the token is in hand, which may wait for a grant's renewal.
        let token = self.token().await?;
        let asked_at = Timestamp::from(laravel::now());
        let answer = github::repository_access(token, repository).await?;
        if let Err(error) = store(self.user.id, repository, answer, asked_at).await {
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

fn stored_key(user_id: u64, repository: &Repository) -> String {
    format!(
        "repository-access:{user_id}:{}",
        repository.to_string().to_ascii_lowercase()
    )
}

/// Keeps GitHub's answer to what the person may do with the repository, which a live ask with
/// their token, started at `asked_at`, just gave. It replaces the answer stored before, a refusal
/// among them, unless that one was asked for later: a slow allow never undoes a newer refusal
/// (ADR-0007). The answer is dated when it is stored, as before, so a refusal's retry waits from
/// GitHub's answer, not from the start of a slow ask.
pub async fn store(
    user_id: u64,
    repository: &Repository,
    access: RepositoryAccess,
    asked_at: Timestamp,
) -> laravel::Result<()> {
    let store = cache::store(STORE)?;
    let key = stored_key(user_id, repository);
    // Compared and written under one lock, so a slower ask never writes between the two.
    let lock = store.lock(&format!("{key}:writing"), WRITING_SECONDS.seconds());
    lock.block(WRITING_SECONDS.seconds())
        .get(|| async {
            if stored(user_id, repository)
                .await?
                .is_some_and(|stored| stored.asked.unwrap_or(stored.at) > asked_at)
            {
                return Ok(());
            }
            let stored = Stored {
                access,
                at: Timestamp::from(laravel::now()),
                asked: Some(asked_at),
            };
            if !writes(lock.refresh().await?, &stored) {
                return Ok(());
            }
            store.put(&key, &stored, STORED_DAYS.days()).await
        })
        .await
}

/// Whether an answer compared under the `:writing` lock is written. One whose write outlived the
/// lock may race a newer answer, so it fails closed: an allow is dropped, and a refusal is kept,
/// since a refusal over a newer allow only hides.
fn writes(still_locked: bool, answer: &Stored) -> bool {
    still_locked || answer.refuses()
}

/// GitHub's last answer for the person and repository, of any age. GitHub is not asked.
pub async fn stored(user_id: u64, repository: &Repository) -> laravel::Result<Option<Stored>> {
    Ok(cache::store(STORE)?
        .get(&stored_key(user_id, repository))
        .await
        .unwrap_or(None))
}

/// Whether GitHub's last answer for the person and repository refused them the repository,
/// however long ago. A missing answer is no refusal.
pub async fn denied(user_id: u64, repository: &Repository) -> laravel::Result<bool> {
    Ok(stored(user_id, repository)
        .await?
        .is_some_and(|stored| stored.refuses()))
}

/// Whether GitHub's last answer for the person and repository allowed them to read it, and came
/// no earlier than `since`. A missing answer, a refusal and an older allow are no. GitHub is not
/// asked: a reader that cannot ask, such as the Warnings count, shows a launcher what GitHub said
/// of their own Box only while such an allow stands (ADR-0007).
pub async fn allowed_since(user_id: u64, repository: &Repository, since: Timestamp) -> laravel::Result<bool> {
    Ok(stored(user_id, repository)
        .await?
        .is_some_and(|stored| !stored.refuses() && stored.at >= since))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(access: RepositoryAccess) -> Stored {
        Stored {
            access,
            at: Timestamp::UNIX_EPOCH,
            asked: None,
        }
    }

    #[test]
    fn a_write_that_outlived_its_lock_fails_closed() {
        assert!(writes(true, &answer(RepositoryAccess::Read)));
        assert!(writes(true, &answer(RepositoryAccess::None)));
        assert!(
            !writes(false, &answer(RepositoryAccess::Read)),
            "a late allow is dropped"
        );
        assert!(writes(false, &answer(RepositoryAccess::None)), "a late refusal is kept");
    }
}
