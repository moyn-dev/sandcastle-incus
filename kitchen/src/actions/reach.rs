//! Whether a person still reaches a Box, asked again while their terminal is open (#324).
//!
//! The question at the door is `BoxPolicy::reach`. This is the same question later, when the
//! request and its session are gone: the same rule (`boxes::decide`), and the membership of the
//! organization, which sign-in asked about for the door.

use laravel::auth::social::Token;

use crate::actions::membership::{self, Membership, Unasked};
use crate::actions::{boxes, github};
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

/// Asks now. `kept` is the GitHub token of the request that opened the terminal; the person's
/// newest one is used when there is one (`github::newest_token`).
pub async fn still(user_id: u64, record: &BoxRecord, kept: &Token) -> Reach {
    match lost(user_id, record, kept).await {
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

async fn lost(user_id: u64, record: &BoxRecord, kept: &Token) -> laravel::Result<Option<Lost>> {
    // Read again: the membership answers are kept on the person.
    let Some(user) = User::find(user_id).await? else {
        return Ok(Some(Lost::Access));
    };

    match membership::of(&user).await? {
        Membership::Member => {}
        Membership::NotMember { .. } => return Ok(Some(Lost::Membership)),
        Membership::Unknown {
            why: Unasked::GitHubFailed,
            ..
        } => return Err(laravel::Error::msg("GitHub could not be asked about the membership")),
        // The Kitchen has nothing of its own to ask with, so the person's token asks, as at
        // sign-in.
        Membership::Unknown {
            why: Unasked::NoCredential,
            ..
        } => {
            let token = github::newest_token(&user, kept)?;
            if membership::refusal(&user.login, &token).await?.is_some() {
                return Ok(Some(Lost::Membership));
            }
            membership::confirmed(&user).await;
        }
    }

    let repository = record.repository()?;
    // Only someone who is not the launcher needs a token here, as in `boxes::access`.
    let access = boxes::decide(&user, record.user_id, async {
        let token = github::newest_token(&user, kept)?;
        github::repository_access(&token, &repository).await
    })
    .await?;

    Ok((!access.can_reach()).then_some(Lost::Access))
}
