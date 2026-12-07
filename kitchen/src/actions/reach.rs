//! Whether a person reaches a Box, which is a shell on it. One rule, [`lost`], for the door of
//! every way onto a Box in a browser (the terminal page, its socket, the pairing routes) and for
//! the open terminal that asks again later, when the request and its session are gone (#324).
//!
//! The rule asks two things: the membership of the organization (`actions::membership`, with
//! that module's bound), so the launcher is asked about too, and `boxes::decide` with
//! `Access::can_reach()`. A person found to be no member is cut off, as `membership::standing`
//! does for `sc`.

use laravel::auth::social::Token;
use laravel::prelude::*;

use crate::actions::boxes;
use crate::actions::github::{self, GitHubSource};
use crate::actions::membership::{self, Membership, Unasked};
use crate::models::{BoxRecord, User};

/// One answer to "does this person still reach this Box".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Yes,
    No(Lost),
    /// GitHub could not be asked, or the person's token is of no use any more. Neither a yes nor
    /// a no.
    Unknown,
}

/// What a person lost who reaches a Box no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// They are no active member of the organization: the launcher too.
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
}

impl TokenFrom<'_> {
    async fn token(self, user: &User) -> laravel::Result<Token> {
        match self {
            Self::Request(source) => source.token(user).await,
            Self::AtHand(token) => Ok(token.clone()),
            Self::NewestOr(kept) => Ok(github::newest_token(user, kept)?),
        }
    }
}

/// What the person lost, if they do not reach the Box now. The token is read only when GitHub
/// must be asked with the person's own: about someone who is not the launcher, and about the
/// membership in a Kitchen whose GitHub App cannot read the members.
///
/// A person who is no member is cut off here (`membership::cut_off`): their sessions and CLI
/// tokens end, so no reload brings them back in. An error means GitHub could not be asked, and
/// is never an allow.
pub async fn lost(user: &User, record: &BoxRecord, token: TokenFrom<'_>) -> laravel::Result<Option<Lost>> {
    match membership::of(user).await? {
        Membership::Member => {}
        Membership::NotMember { answer } => return left(user, &answer).await,
        Membership::Unknown {
            why: Unasked::GitHubFailed,
            ..
        } => {
            return Err(laravel::abort_with(
                503,
                "GitHub could not be asked whether you are still a member of the organization. Try again in a minute.",
            ));
        }
        // The Kitchen has nothing of its own to ask with, so the person's token asks, as at
        // sign-in.
        Membership::Unknown {
            why: Unasked::NoCredential,
            ..
        } => {
            if let Some(answer) = membership::refusal(&user.login, &token.token(user).await?).await? {
                return left(user, &answer).await;
            }
            membership::confirmed(user).await;
        }
    }

    let repository = record.repository()?;
    let access = boxes::decide(user, record.user_id, async {
        github::repository_access(&token.token(user).await?, &repository).await
    })
    .await?;

    Ok((!access.can_reach()).then_some(Lost::Access))
}

async fn left(user: &User, answer: &str) -> laravel::Result<Option<Lost>> {
    let ended = membership::cut_off(user).await?;
    tracing::info!(
        login = %user.login,
        answer,
        tokens = ended.tokens,
        sessions = ended.sessions,
        "a person who is no member of the organization was cut off on the way onto a Box"
    );

    Ok(Some(Lost::Membership))
}

/// The record of a Box the person reaches, for a page in the browser. Any other Box is no Box: a
/// `404`.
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
            return Ok(Some(Lost::Access));
        };

        lost(&user, record, TokenFrom::NewestOr(kept)).await
    };

    match asked.await {
        Ok(None) => Reach::Yes,
        Ok(Some(lost)) => Reach::No(lost),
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
