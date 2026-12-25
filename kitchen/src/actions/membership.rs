//! Whether a person is still an active member of the Launch Project's organization. Sign-in asks
//! GitHub once. A CLI token is used for weeks and a terminal stays open for hours, so the Kitchen
//! asks again while they are in use (#314, #324).
//!
//! A positive answer is kept on the person (`membership_confirmed_at`) and trusted for
//! [`RECHECK_MINUTES`]. Only an answer from GitHub writes it: plain use of a token never does. A
//! negative answer is never kept.
//!
//! One rule says what an answer means, for every caller: [`standing`] for a request of `sc`, and
//! [`standing_with`] for a way onto a Box, which has the person's own GitHub token.
//!
//! - **A definite no** cuts the person off ([`cut_off`]). Only the Kitchen's own question is
//!   definite: its App reads the members and confirms the account by its id.
//! - **An uncertain no** refuses and revokes nothing. That is a no to the person's own token,
//!   which GitHub also gives a member whose organization enforces SAML single sign-on or
//!   restricts OAuth apps.
//! - **No answer, for a reason the person cannot bring on** ([`Outside`]: an outage, a timeout,
//!   a failure of the Kitchen's own credential): the last positive answer counts for
//!   [`CEILING_HOURS`] ([`Outside::held`]), then the person is refused. Nothing is revoked.
//! - **No answer, because the person's own token failed** ([`Unasked::OwnToken`]): the person
//!   signs in with GitHub again, as when a sign-in expired. The last positive answer does not
//!   count, since a person can make their own token fail. Nothing is revoked.
//!
//! A Kitchen with `KITCHEN_ADMISSION=network` asks none of this (#407, ADR-0004): the network is
//! the admission, so every GitHub account signs in, [`standing`] and [`standing_with`] answer
//! [`Standing::Served`], and no answer is noted. What GitHub says of each repository still decides
//! every Launch, view and way onto a Box.

use laravel::auth::social::Token;
use laravel::db::{self, col};
use laravel::model::update;
use laravel::time::{Timestamp, ToSpan};

use crate::actions::github::{self, GitHubTokenNeeded};
use crate::actions::{cli, github_app, github_grant, workstation_sign_ups, workstations};
use crate::config::admission::Admission;
use crate::config::github::GitHub;
use crate::models::{CliSignIn, CliToken, User, Workstation};

/// The bound: how long a positive answer is trusted before GitHub is asked again. A person who
/// left the organization loses `sc` within this time.
pub const RECHECK_MINUTES: i64 = 5;

/// The ceiling: how long the last positive answer counts while GitHub cannot be asked.
pub const CEILING_HOURS: i64 = 24;

/// How long the Kitchen waits after an ask that failed. Without it every request during an
/// outage would wait for GitHub's timeout.
const RETRY_SECONDS: i64 = 60;

/// What the Kitchen knows of a person's membership now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Membership {
    /// GitHub said so within the bound.
    Member,
    /// GitHub says the person is no active member. `answer` is what it answered.
    NotMember { answer: String },
    /// GitHub could not be asked. `since` is the last positive answer, if there ever was one.
    Unknown { since: Option<Timestamp>, why: Outside },
}

/// Why GitHub could not be asked about a person, by who controls the cause. Only [`Outside`]
/// has the ceiling ([`Outside::held`]), so no failure of the person's own token can reach it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unasked {
    Outside(Outside),
    /// The person's own GitHub token could not ask: GitHub rejects it, limits its rate, or
    /// answers it with something that is neither a yes nor a no. The person can bring each of
    /// these on, so they sign in with GitHub again and the last positive answer does not count.
    OwnToken,
}

impl Unasked {
    /// Sorts an ask with the person's own token that failed. Only what is known to be out of
    /// the person's hands is [`Outside`]. Every other error is the token's, and so is each kind
    /// of error that is added later.
    fn with_own_token(error: &laravel::Error) -> Self {
        if github::is_outage(error) {
            Self::Outside(Outside::GitHubFailed)
        } else {
            Self::OwnToken
        }
    }
}

/// A reason GitHub could not be asked that the person cannot bring on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outside {
    /// The Kitchen has nothing to ask with: no GitHub App of its own, or one that is not
    /// installed on the organization with `members: read`. Only the person's own GitHub token
    /// can answer, which a browser trip brings.
    NoCredential,
    /// No response arrived or GitHub answered with a server error, whoever asked. Or the
    /// Kitchen's own App could not ask: its credential failed or ran into its rate limit.
    GitHubFailed,
}

impl Outside {
    /// Whether a last positive answer still counts: it is inside the ceiling. The one place
    /// that tests it.
    pub fn held(self, since: Option<Timestamp>) -> bool {
        let now = Timestamp::from(laravel::now());

        since.is_some_and(|since| now < since + CEILING_HOURS.hours())
    }
}

/// What the rule says of a person now.
pub enum Standing {
    Served,
    /// The person is no member: they were cut off.
    Left,
    /// The membership could not be confirmed inside the ceiling. The person is refused with
    /// this error and nothing is revoked.
    Refused(laravel::Error),
}

/// What the rule says where the person's own GitHub token could be asked with.
pub enum Asked {
    Settled(Standing),
    /// GitHub said no to the person's own token. The person is refused and nothing is revoked.
    Doubted,
}

/// The rule for a caller that has nothing of the person's to ask with. The `CliTokens` guard
/// calls it for a request with a CLI token, so every route behind the guard gets the same answer.
/// A Box's renewal (`box_github::renew`) calls it for the Box's launcher.
pub async fn standing(user: &User) -> laravel::Result<Standing> {
    if !Admission::now().is_organization() {
        return Ok(Standing::Served);
    }
    settled(user, of(user).await?).await
}

/// The rule for a way onto a Box: the terminal, a pairing link, and the open terminal that asks
/// again. Where the Kitchen has nothing of its own to ask with, `own` asks: the person's GitHub
/// token, which is awaited only then. An error is [`GitHubTokenNeeded`] when the token failed, or
/// there is none: a door sends the person through GitHub, an open terminal counts its tolerance.
pub async fn standing_with(user: &User, own: impl Future<Output = laravel::Result<Token>>) -> laravel::Result<Asked> {
    if !Admission::now().is_organization() {
        return Ok(Asked::Settled(Standing::Served));
    }
    let since = match of(user).await? {
        Membership::Unknown {
            since,
            why: Outside::NoCredential,
        } => since,
        known => return Ok(Asked::Settled(settled(user, known).await?)),
    };

    Ok(match refusal(&user.login, &own.await?).await {
        Ok(None) => {
            confirmed(user).await;
            Asked::Settled(Standing::Served)
        }
        Ok(Some(answer)) => {
            tracing::info!(login = %user.login, answer, "GitHub said no to a person's own token: refused, nothing revoked");
            Asked::Doubted
        }
        Err(error) => match Unasked::with_own_token(&error) {
            Unasked::Outside(why) => {
                tracing::warn!(login = %user.login, %error, "GitHub could not be asked about a member with their own token");
                Asked::Settled(unasked(user, since, why))
            }
            Unasked::OwnToken => {
                tracing::info!(login = %user.login, %error, "a person's own token could not ask about their membership: they sign in again");
                return Err(GitHubTokenNeeded.into());
            }
        },
    })
}

async fn settled(user: &User, membership: Membership) -> laravel::Result<Standing> {
    Ok(match membership {
        Membership::Member => Standing::Served,
        Membership::NotMember { answer } => {
            let ended = cut_off(user).await?;
            tracing::info!(
                login = %user.login,
                answer,
                tokens = ended.tokens,
                sessions = ended.sessions,
                "a person who is no member of the organization was cut off"
            );
            Standing::Left
        }
        Membership::Unknown { since, why } => unasked(user, since, why),
    })
}

fn unasked(user: &User, since: Option<Timestamp>, why: Outside) -> Standing {
    if why.held(since) {
        return Standing::Served;
    }

    Standing::Refused(match why {
        // `sc` renews through the browser, where the approval asks GitHub with the person's own
        // token.
        Outside::NoCredential => GitHubTokenNeeded.into(),
        // Not a `5xx`: `sc` sends a request the Kitchen failed again, and this is a refusal.
        Outside::GitHubFailed => laravel::abort_with(
            403,
            format!(
                "The Kitchen could not ask GitHub for {CEILING_HOURS} hours whether {} is still a member of the {} \
                 organization, so it does not let them in now. Try again when GitHub answers.",
                user.login,
                laravel::config().section::<GitHub>().org.as_deref().unwrap_or("GitHub"),
            ),
        ),
    })
}

/// Whether the rule serves the person without asking anyone: `network` admission, or a positive
/// answer within the bound. The Dashboard's first response shows the T3 part of a card only
/// then, and leaves the rest to its stream (#567).
pub fn served_from_store(user: &User) -> bool {
    let now = Timestamp::from(laravel::now());

    !Admission::now().is_organization()
        || user
            .membership_confirmed_at
            .is_some_and(|confirmed| now < confirmed + RECHECK_MINUTES.minutes())
}

/// The person's membership: the answer GitHub gave within the bound, or a new one.
pub async fn of(user: &User) -> laravel::Result<Membership> {
    let now = Timestamp::from(laravel::now());
    if user
        .membership_confirmed_at
        .is_some_and(|confirmed| now < confirmed + RECHECK_MINUTES.minutes())
    {
        return Ok(Membership::Member);
    }
    let unknown = |why| Membership::Unknown {
        since: user.membership_confirmed_at,
        why,
    };

    let Some(asker) = Asker::at_hand().await? else {
        return Ok(unknown(Outside::NoCredential));
    };
    if user
        .membership_asked_at
        .is_some_and(|asked| now < asked + RETRY_SECONDS.seconds())
    {
        return Ok(unknown(Outside::GitHubFailed));
    }

    match asker.ask(user).await {
        Ok(github::Membership::Active) => {
            confirmed(user).await;
            Ok(Membership::Member)
        }
        Ok(github::Membership::Inactive { answer }) => Ok(Membership::NotMember { answer }),
        Err(error) => {
            tracing::warn!(login = %user.login, %error, "GitHub could not be asked about a member");
            stamp(user, None).await;
            Ok(unknown(Outside::GitHubFailed))
        }
    }
}

/// Why the person may not use the Kitchen, worded for them, asked of GitHub with their own
/// token. `None` for an active member, and for everyone under `network` admission. Sign-in and
/// the approval of a CLI sign-in both ask here.
pub async fn refusal(login: &str, token: &Token) -> laravel::Result<Option<String>> {
    if !Admission::now().is_organization() {
        return Ok(None);
    }
    let config = laravel::config();
    let Some(org) = &config.section::<GitHub>().org else {
        return Ok(Some(
            "This Kitchen has no GitHub organization set, so nobody may sign in yet.".to_owned(),
        ));
    };

    Ok(match github::membership(token, org).await? {
        github::Membership::Active => None,
        github::Membership::Inactive { answer } => Some(format!(
            "{login} is not an active member of the {org} organization on GitHub (GitHub answered {answer})."
        )),
    })
}

/// Notes that GitHub just said the person is an active member. A note that cannot be written is
/// logged and the request goes on, as with a token's last use: the next request asks again.
/// Under `network` admission nothing asked, so nothing is noted.
pub async fn confirmed(user: &User) {
    if !Admission::now().is_organization() {
        return;
    }
    stamp(user, Some(Timestamp::from(laravel::now()))).await;
}

/// What a cut-off ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutOff {
    pub tokens: u64,
    pub sessions: u64,
}

/// Ends everything a person holds in the Kitchen: each CLI token with its grants, each CLI
/// sign-in they approved that no CLI collected yet, their browser sessions, the copy of their
/// GitHub token in memory, their GitHub grant and their Link drafts. It does not keep them out: whoever is a member signs in again.
pub async fn cut_off(user: &User) -> laravel::Result<CutOff> {
    github::forget_newest_token(user);
    github_grant::forget(user.id).await?;
    crate::actions::links::drafts::forget(user.id).await?;
    // The sign-ins go first: one left behind would mint a token after the tokens are gone. A
    // poll that claimed its sign-in a moment ago can still mint one.
    for sign_in in CliSignIn::query().filter(CliSignIn::user_id.eq(user.id)).get().await? {
        cli::withdraw(&sign_in).await?;
    }
    let tokens = CliToken::query().filter(CliToken::user_id.eq(user.id)).get().await?;
    for token in &tokens {
        cli::revoke(token).await?;
    }
    // A Workstation's sign-ups go first, in one write, then the Workstations: a poll that
    // committed before that write made a Workstation the next query finds (ADR-0009, decision 3).
    workstation_sign_ups::withdraw_all_of(user).await?;
    for workstation in Workstation::query()
        .filter(Workstation::user_id.eq(user.id))
        .get()
        .await?
    {
        workstations::remove(&workstation).await?;
    }
    // The table is there with every session driver, and holds the sessions of the `database`
    // driver, which a deployed Kitchen runs.
    let sessions = db::table("sessions")
        .filter(col("user_id").eq(user.id))
        .delete()
        .await?;

    Ok(CutOff {
        tokens: tokens.len() as u64,
        sessions,
    })
}

/// What the Kitchen asks GitHub with about a person who is not there.
enum Asker {
    Simulated,
    App {
        reader: Box<github_app::MembersReader>,
        org: String,
    },
}

impl Asker {
    async fn at_hand() -> laravel::Result<Option<Self>> {
        if github::is_simulated() {
            return Ok(Some(Self::Simulated));
        }
        let Some(org) = laravel::config().section::<GitHub>().org.clone() else {
            return Ok(None);
        };

        Ok(github_app::members_reader(&org).await?.map(|reader| Self::App {
            reader: Box::new(reader),
            org,
        }))
    }

    async fn ask(&self, user: &User) -> laravel::Result<github::Membership> {
        match self {
            Self::Simulated if github::simulated_left(&user.login).await? => Ok(github::Membership::Inactive {
                answer: "simulated: not a member".to_owned(),
            }),
            Self::Simulated => Ok(github::Membership::Active),
            Self::App { reader, org } => reader.membership(org, &user.login, user.github_id).await,
        }
    }
}

/// Writes when GitHub was asked, and when it confirmed. The row is written by its id, so a
/// request that read the person earlier never writes an older stamp over a newer column.
async fn stamp(user: &User, confirmed: Option<Timestamp>) {
    let now = Timestamp::from(laravel::now());
    let users = User::query().filter(User::id.eq(user.id));
    let written = match confirmed {
        Some(confirmed) => {
            update!(users {
                membership_confirmed_at: confirmed,
                membership_asked_at: now,
            })
            .await
        }
        None => {
            update!(users {
                membership_asked_at: now
            })
            .await
        }
    };
    if let Err(error) = written {
        tracing::warn!(login = %user.login, %error, "a membership answer was not noted");
    }
}
