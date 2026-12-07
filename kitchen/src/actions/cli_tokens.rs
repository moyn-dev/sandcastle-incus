//! A person's CLI tokens as `sc kitchen token` lists and revokes them (#314). A token is named
//! by its id: the Kitchen keeps only the hash of a token and can show no value.

use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::cli;
use crate::actions::membership::{self, CutOff};
use crate::models::{CliToken, KitchenPolicy, User};

/// Whose tokens a listing names.
pub enum Whose {
    Own,
    /// Every token of a login, for a Kitchen admin.
    Of(String),
    /// Every token there is, for a Kitchen admin.
    Everyone,
}

#[derive(Debug, Serialize)]
pub struct Listed {
    pub id: u64,
    pub login: String,
    /// What the CLI called itself when it signed in.
    pub name: String,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
    /// The token the request came with.
    pub current: bool,
}

/// The tokens the person asked for, oldest first: their own, or, for a Kitchen admin, those of
/// a login or of everyone. An admin's question about a login nobody signed in with is a `404`.
pub async fn listed(user: &User, current: &CliToken, whose: Whose) -> laravel::Result<Vec<Listed>> {
    let people = match whose {
        Whose::Own => vec![user.clone()],
        Whose::Of(login) => {
            admins_only(user).await?;
            people(&login).await?
        }
        Whose::Everyone => {
            admins_only(user).await?;
            User::all().await?
        }
    };

    let mut listed = Vec::new();
    for person in &people {
        let tokens = CliToken::query()
            .filter(CliToken::user_id.eq(person.id))
            .order_by(CliToken::id.asc())
            .get()
            .await?;
        listed.extend(tokens.into_iter().map(|token| Listed {
            id: token.id,
            login: person.login.clone(),
            current: token.token_hash == current.token_hash,
            name: token.name,
            created_at: token.created_at,
            last_used_at: token.last_used_at,
        }));
    }
    listed.sort_by_key(|token| token.id);

    Ok(listed)
}

/// Revokes one of the person's own tokens. Another person's token is a `404`, as one that does
/// not exist. The token the request came with ends through `sc kitchen sign-out`, which also
/// forgets it on the person's machine.
pub async fn revoke_own(user: &User, current: &CliToken, id: u64) -> laravel::Result<()> {
    let token = CliToken::first_where(CliToken::id.eq(id) & CliToken::user_id.eq(user.id))
        .await?
        .or_abort(404)?;
    if token.token_hash == current.token_hash {
        return Err(laravel::abort_with(
            409,
            "This is the token sc is signed in with. Run `sc kitchen sign-out` to end it.",
        ));
    }

    cli::revoke(&token).await
}

/// What a Kitchen admin's cut-off of a login ended.
#[derive(Debug, Serialize)]
pub struct Revoked {
    pub login: String,
    /// CLI tokens revoked.
    pub tokens: u64,
    /// Browser sessions ended.
    pub sessions: u64,
}

/// A Kitchen admin ends every CLI token and browser session of a login at once. It keeps
/// nobody out: membership of the organization decides who signs in, so a member signs in again.
pub async fn revoke_all_of(admin: &User, login: &str) -> laravel::Result<Revoked> {
    admins_only(admin).await?;

    let mut ended = CutOff { tokens: 0, sessions: 0 };
    for person in people(login).await? {
        let CutOff { tokens, sessions } = membership::cut_off(&person).await?;
        ended.tokens += tokens;
        ended.sessions += sessions;
    }
    tracing::info!(
        admin = %admin.login,
        login,
        tokens = ended.tokens,
        sessions = ended.sessions,
        "a Kitchen admin cut a person off"
    );

    Ok(Revoked {
        login: login.to_owned(),
        tokens: ended.tokens,
        sessions: ended.sessions,
    })
}

async fn admins_only(user: &User) -> laravel::Result<()> {
    if user.can(KitchenPolicy::administer, ()).await? {
        return Ok(());
    }

    Err(laravel::abort_with(
        403,
        "Only a Kitchen admin may see or revoke another person's CLI tokens.",
    ))
}

/// Everyone who signed in with the login, in any case. A login can pass from one account to
/// another, and then both are meant: the admin named a login, not an account.
async fn people(login: &str) -> laravel::Result<Vec<User>> {
    let people: Vec<User> = User::all()
        .await?
        .into_iter()
        .filter(|person| person.login.eq_ignore_ascii_case(login))
        .collect();
    if people.is_empty() {
        return Err(laravel::abort_with(
            404,
            format!("Nobody with the login {login} has signed in to this Kitchen."),
        ));
    }

    Ok(people)
}
