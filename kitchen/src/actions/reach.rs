//! Whether a person reaches a Box, which is a shell on it. One rule, [`lost`], for the door of
//! every way onto a Box (the terminal page, its socket, the pairing routes in the browser and of
//! `sc`) and for the open terminal that asks again later, when the request and its session are
//! gone (#324).
//!
//! The rule asks two things. The membership of the organization, so the launcher is asked about
//! too: `membership::standing_with` owns what a no, an uncertain no and no answer mean, and this
//! module adds nothing to it. Then `boxes::decide` with `Access::can_reach()`.

use laravel::auth::social::Token;
use laravel::prelude::*;

use crate::actions::boxes;
use crate::actions::github::{self, GitHubSource, RepositoryAccess};
use crate::actions::membership::{self, Asked, Standing};
use crate::models::{BoxRecord, User};

/// One answer to "does this person still reach this Box".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Yes,
    No(Lost),
    /// GitHub could not be asked about the repository, or the person's token is of no use any
    /// more. Neither a yes nor a no, and nothing stored says how old the last yes is: the open
    /// terminal counts from its own.
    Unknown,
    /// The membership could not be confirmed inside its ceiling (`membership::Outside::held`). The door
    /// refuses the person now, so the open terminal ends now.
    Unconfirmed,
}

/// What a person lost who reaches a Box no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// GitHub says they are no active member of the organization: the launcher too.
    Membership,
    /// They are not the launcher and cannot write to the Box's repository.
    Access,
}

impl Lost {
    /// The sentence for the person, short enough for a WebSocket close frame (123 bytes).
    pub fn words(self) -> &'static str {
        match self {
            Self::Membership => "You are no longer a member of the organization on GitHub.",
            Self::Access => "You can no longer write to this Box's repository on GitHub.",
        }
    }
}

/// Where the person's own GitHub token comes from, when the rule needs it.
#[derive(Clone, Copy)]
pub enum TokenFrom<'a> {
    /// A request's session, read only when needed: a launcher's page works without a token.
    Request(GitHubSource<'a>),
    /// The token the request has read already.
    AtHand(&'a Token),
    /// An open terminal: the token of the person's newest sign-in, or the one it was opened
    /// with (`github::newest_token`).
    NewestOr(&'a Token),
    /// The token a session holds as it was read again, if any: the Dashboard's stream (#567).
    Held(Option<&'a Token>),
}

impl TokenFrom<'_> {
    async fn token(self, user: &User) -> laravel::Result<Token> {
        match self {
            Self::Request(source) => source.token(user).await,
            Self::AtHand(token) => Ok(token.clone()),
            Self::NewestOr(kept) => Ok(github::newest_token(user, kept)?),
            Self::Held(held) => Ok(held.cloned().ok_or(github::GitHubTokenNeeded)?),
        }
    }
}

/// One answer of the rule.
enum Answer {
    Reaches,
    Lost(Lost),
    /// The membership could not be confirmed inside its ceiling: the refusal for the person.
    Unconfirmed(laravel::Error),
}

/// The token is read only when GitHub must be asked with the person's own: about someone who is
/// not the launcher, and about the membership in a Kitchen whose GitHub App cannot read the
/// members. An error is the token's or the repository question's, and is never an allow.
async fn ask(user: &User, record: &BoxRecord, token: TokenFrom<'_>) -> laravel::Result<Answer> {
    if let Some(refused) = member(user, token).await? {
        return Ok(refused);
    }

    let target = record.target()?;
    let access = boxes::decide(user, record.user_id, record.audience(), async {
        match target.repository() {
            Some(repository) => github::repository_access(&token.token(user).await?, repository).await,
            None => Ok(RepositoryAccess::None),
        }
    })
    .await?;

    Ok(if access.can_reach() {
        Answer::Reaches
    } else {
        Answer::Lost(Lost::Access)
    })
}

/// The membership half of the rule: `None` while the person is served.
async fn member(user: &User, token: TokenFrom<'_>) -> laravel::Result<Option<Answer>> {
    Ok(match membership::standing_with(user, token.token(user)).await? {
        Asked::Settled(Standing::Served) => None,
        Asked::Settled(Standing::Left) | Asked::Doubted => Some(Answer::Lost(Lost::Membership)),
        Asked::Settled(Standing::Refused(refusal)) => Some(Answer::Unconfirmed(refusal)),
    })
}

/// The membership half of the rule, asked again for the Dashboard's stream (#567): whether the
/// person still reaches the Boxes their repository access lets them reach. It answers as
/// [`still`] does, so the stream counts the terminal's tolerance on [`Reach::Unknown`].
pub async fn membership(user: &User, token: TokenFrom<'_>) -> Reach {
    match member(user, token).await {
        Ok(None | Some(Answer::Reaches)) => Reach::Yes,
        Ok(Some(Answer::Lost(lost))) => Reach::No(lost),
        Ok(Some(Answer::Unconfirmed(_))) => Reach::Unconfirmed,
        Err(error) => {
            tracing::info!(login = %user.login, %error, "an open Dashboard could not ask about a membership");
            Reach::Unknown
        }
    }
}

/// What the person lost, if they do not reach the Box now, for a door. A membership that could
/// not be confirmed inside its ceiling is the error `membership` words, which `sc` gets too.
pub async fn lost(user: &User, record: &BoxRecord, token: TokenFrom<'_>) -> laravel::Result<Option<Lost>> {
    match ask(user, record, token).await? {
        Answer::Reaches => Ok(None),
        Answer::Lost(lost) => Ok(Some(lost)),
        Answer::Unconfirmed(refusal) => Err(refusal),
    }
}

/// The record of a Box the person reaches, for a page in the browser and for `sc`. Any other Box
/// is no Box: a `404`.
pub async fn find_box(source: GitHubSource<'_>, user: &User, machine: &str) -> laravel::Result<BoxRecord> {
    let record = BoxRecord::first_where(BoxRecord::machine.eq(machine))
        .await?
        .or_abort(404)?;
    if lost(user, &record, TokenFrom::Request(source)).await?.is_some() {
        return Err(laravel::abort(404));
    }

    Ok(record)
}

/// Asks again for an open terminal. `kept` is the GitHub token of the request that opened it; the
/// person's newest one is used when there is one (`github::newest_token`).
pub async fn still(user_id: u64, record: &BoxRecord, kept: &Token) -> Reach {
    let asked = async {
        // Read again: the membership answers are kept on the person.
        let Some(user) = User::find(user_id).await? else {
            return Ok(Answer::Lost(Lost::Access));
        };

        ask(&user, record, TokenFrom::NewestOr(kept)).await
    };

    match asked.await {
        Ok(Answer::Reaches) => Reach::Yes,
        Ok(Answer::Lost(lost)) => Reach::No(lost),
        Ok(Answer::Unconfirmed(refusal)) => {
            tracing::warn!(machine = %record.machine, %refusal, "an open terminal ends: the membership is not confirmed");
            Reach::Unconfirmed
        }
        Err(error) => {
            tracing::warn!(
                machine = %record.machine,
                %error,
                "an open terminal could not ask whether its person still reaches the Box"
            );
            Reach::Unknown
        }
    }
}
