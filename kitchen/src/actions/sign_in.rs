use laravel::auth::social::Token;
use laravel::model::{create, update};

use crate::actions::github::Person;
use crate::actions::membership;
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
    if let Some(reason) = membership::refusal(&person.login, token).await? {
        return Ok(SignIn::Refused(Refusal {
            login: person.login.clone(),
            reason,
        }));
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

    membership::confirmed(&user).await;

    Ok(SignIn::SignedIn(user))
}
