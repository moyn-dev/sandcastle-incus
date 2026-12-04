use laravel::auth::social::Token;
use laravel::model::{create, update};

use crate::actions::github::{self, Membership, Person};
use crate::config::github::GitHub;
use crate::models::User;

pub enum SignIn {
    SignedIn(User),
    Refused(Refusal),
}

/// Why a person may not sign in, worded for them.
pub struct Refusal {
    pub login: String,
    pub reason: String,
}

/// Lets in an active member of the Launch Project's organization, and records who they are.
pub async fn sign_in(person: &Person, token: &Token) -> laravel::Result<SignIn> {
    let refuse = |reason: String| {
        Ok(SignIn::Refused(Refusal {
            login: person.login.clone(),
            reason,
        }))
    };

    let config = laravel::config();
    let Some(org) = &config.section::<GitHub>().org else {
        return refuse("This Kitchen has no GitHub organization set, so nobody may sign in yet.".to_owned());
    };
    if let Membership::Inactive { answer } = github::membership(token, org).await? {
        return refuse(format!(
            "{} is not an active member of the {org} organization on GitHub (GitHub answered {answer}).",
            person.login
        ));
    }

    let user = match User::first_where(User::github_id.eq(person.id)).await? {
        Some(mut user) => {
            update!(user {
                login: &person.login,
                name: &person.name,
                avatar_url: &person.avatar_url,
            })
            .await?;
            user
        }
        None => {
            create!(User {
                github_id: person.id,
                login: &person.login,
                name: &person.name,
                avatar_url: &person.avatar_url,
            })
            .await?
        }
    };

    Ok(SignIn::SignedIn(user))
}
