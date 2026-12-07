//! Whether a person is still an active member of the Launch Project's organization, for the
//! requests of `sc`. Sign-in asks GitHub once. A CLI token is used for weeks, so the Kitchen asks
//! again while the token is in use (#314).
//!
//! A positive answer is kept on the person (`membership_confirmed_at`) and trusted for
//! [`RECHECK_MINUTES`]. Only an answer from GitHub writes it: plain use of a token never does. A
//! negative answer is never kept: it cuts the person off ([`cut_off`]). When GitHub cannot be
//! asked, the last positive answer counts for [`CEILING_HOURS`] and nothing is revoked.

use laravel::auth::social::Token;
use laravel::db::{self, col};
use laravel::model::update;
use laravel::time::{Timestamp, ToSpan};

use crate::actions::github::{self, GitHubTokenNeeded};
use crate::actions::{cli, github_app};
use crate::config::github::GitHub;
use crate::models::{CliSignIn, CliToken, User};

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
    Unknown { since: Option<Timestamp>, why: Unasked },
}

/// Why GitHub could not be asked about a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unasked {
    /// The Kitchen has nothing to ask with: no GitHub App of its own, or one that is not
    /// installed on the organization with `members: read`. Only the person's own GitHub token
    /// can answer, which a browser trip brings.
    NoCredential,
    /// GitHub did not answer, or answered with something that says nothing about the person:
    /// an outage, a rate limit, a timeout.
    GitHubFailed,
}

/// What a request with a CLI token gets.
pub enum Standing {
    Served,
    /// The person is no member: they were cut off, and the request is not authenticated.
    Left,
    /// The request is refused and nothing is revoked.
    Refused(laravel::Error),
}

/// Decides whether a person's CLI token is served now, and cuts off a person who left. The
/// `CliTokens` guard is its one caller, so every route behind the guard gets the same answer.
pub async fn standing(user: &User) -> laravel::Result<Standing> {
    let (since, why) = match of(user).await? {
        Membership::Member => return Ok(Standing::Served),
        Membership::NotMember { answer } => {
            let ended = cut_off(user).await?;
            tracing::info!(
                login = %user.login,
                answer,
                tokens = ended.tokens,
                sessions = ended.sessions,
                "a person who is no member of the organization was cut off"
            );
            return Ok(Standing::Left);
        }
        Membership::Unknown { since, why } => (since, why),
    };
    let now = Timestamp::from(laravel::now());
    if since.is_some_and(|since| now < since + CEILING_HOURS.hours()) {
        return Ok(Standing::Served);
    }

    Ok(Standing::Refused(match why {
        // `sc` renews through the browser, where the approval asks GitHub with the person's own
        // token.
        Unasked::NoCredential => GitHubTokenNeeded.into(),
        // Not a `5xx`: `sc` sends a request the Kitchen failed again, and this is a refusal.
        Unasked::GitHubFailed => laravel::abort_with(
            403,
            format!(
                "The Kitchen could not ask GitHub for {CEILING_HOURS} hours whether {} is still a member of the {} \
                 organization, so it does not serve this sign-in now. Try again when GitHub answers.",
                user.login,
                laravel::config().section::<GitHub>().org.as_deref().unwrap_or("GitHub"),
            ),
        ),
    }))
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
        return Ok(unknown(Unasked::NoCredential));
    };
    if user
        .membership_asked_at
        .is_some_and(|asked| now < asked + RETRY_SECONDS.seconds())
    {
        return Ok(unknown(Unasked::GitHubFailed));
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
            Ok(unknown(Unasked::GitHubFailed))
        }
    }
}

/// Why the person may not use the Kitchen, worded for them, asked of GitHub with their own
/// token. `None` for an active member. Sign-in and the approval of a CLI sign-in both ask here.
pub async fn refusal(login: &str, token: &Token) -> laravel::Result<Option<String>> {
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
pub async fn confirmed(user: &User) {
    stamp(user, Some(Timestamp::from(laravel::now()))).await;
}

/// What a cut-off ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutOff {
    pub tokens: u64,
    pub sessions: u64,
}

/// Ends everything a person holds in the Kitchen: each CLI token with its grants, each CLI
/// sign-in they approved that no CLI collected yet, their browser sessions, and the copy of
/// their GitHub token in memory. It does not keep them out: whoever is a member signs in again.
pub async fn cut_off(user: &User) -> laravel::Result<CutOff> {
    github::forget_newest_token(user);
    // The sign-ins go first: one left behind would mint a token after the tokens are gone. A
    // poll that claimed its sign-in a moment ago can still mint one.
    for sign_in in CliSignIn::query().filter(CliSignIn::user_id.eq(user.id)).get().await? {
        cli::withdraw(&sign_in).await?;
    }
    let tokens = CliToken::query().filter(CliToken::user_id.eq(user.id)).get().await?;
    for token in &tokens {
        cli::revoke(token).await?;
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
