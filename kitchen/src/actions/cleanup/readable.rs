//! Which Boxes Cleanup names to a person: their own, and with a GitHub token those of the
//! repositories GitHub says they can read. The page and `sc kitchen cleanup` both ask here.

use laravel::auth::social::Token;
use laravel::prelude::*;

use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, Repository};
use crate::models::{BoxRecord, User};

/// The person's GitHub token when one is at hand. Cleanup asks no trip through GitHub: without a
/// token it names the person's own Boxes only.
pub async fn token_if_any(source: GitHubSource<'_>, user: &User) -> laravel::Result<Option<Token>> {
    match source.token(user).await {
        Ok(token) => Ok(Some(token)),
        Err(error) if error.is::<GitHubTokenNeeded>() => Ok(None),
        Err(error) => Err(error),
    }
}

/// Who may see which Box named, asked once a repository. A GitHub that does not answer hides the
/// others' and fails nothing.
pub struct Readable<'a> {
    user: &'a User,
    token: Option<&'a Token>,
    answers: Vec<(String, bool)>,
}

impl<'a> Readable<'a> {
    pub fn new(user: &'a User, token: Option<&'a Token>) -> Self {
        Self {
            user,
            token,
            answers: Vec::new(),
        }
    }

    pub fn user(&self) -> &User {
        self.user
    }

    pub async fn repository(&mut self, repository: &Repository) -> bool {
        let Some(token) = self.token else {
            return false;
        };
        let key = repository.to_string().to_lowercase();
        if let Some((_, can)) = self.answers.iter().find(|(name, _)| *name == key) {
            return *can;
        }
        let can = github::can_read(token, repository).await.unwrap_or(false);
        self.answers.push((key, can));

        can
    }

    pub async fn record(&mut self, record: &BoxRecord) -> bool {
        if record.user_id == self.user.id {
            return true;
        }
        if !record.audience().admits_others() {
            return false;
        }
        match record.target() {
            Ok(target) => match target.repository() {
                Some(repository) => self.repository(repository).await,
                None => false,
            },
            Err(_) => false,
        }
    }
}

/// The Box a Kitchen admin has Cleanup ask again, with their GitHub token if they have one. A
/// Kitchen admin is no reader of every repository: the Box must be one `/cleanup` names to them.
/// Any other, and a Box that does not exist, are a `404`. Whether the person is a Kitchen admin is
/// the caller's question, asked first.
pub async fn named_box(
    source: GitHubSource<'_>,
    user: &User,
    machine: &str,
) -> laravel::Result<(BoxRecord, Option<Token>)> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .or_abort(404)?;
    let token = token_if_any(source, user).await?;
    if !Readable::new(user, token.as_ref()).record(&record).await {
        return Err(laravel::abort(404));
    }

    Ok((record, token))
}
