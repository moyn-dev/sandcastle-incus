use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::{Value, json};

use crate::actions::github::{self, Repository, RepositoryAccess};
use crate::actions::launch::SecretName;
use crate::actions::repository_secrets::{self, Asked, MAX_VALUE_BYTES, MIN_LINE_CHARS};
use crate::config::github::GitHub;
use crate::models::{RepositorySecret, User};

/// The secrets a repository asks for, which of them have a value, and the forms to set or
/// remove one. Never a value.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo)): Params<(String, String)>,
) -> laravel::Result<Page> {
    let (repository, token) = admin_of(&user, &session, &owner, &repo).await?;

    let mut stored: BTreeMap<String, RepositorySecret> = repository_secrets::stored(&repository)
        .await?
        .into_iter()
        .map(|secret| (secret.name.clone(), secret))
        .collect();
    let mut setters: BTreeMap<u64, String> = BTreeMap::new();
    for secret in stored.values() {
        if let Entry::Vacant(entry) = setters.entry(secret.set_by) {
            let login = User::find(secret.set_by)
                .await?
                .map_or_else(String::new, |user| user.login);
            entry.insert(login);
        }
    }
    let value_of = |secret: Option<&RepositorySecret>| {
        secret.map(|secret| {
            json!({
                "set_by": setters.get(&secret.set_by),
                "set_at": secret.set_at.to_string(),
            })
        })
    };

    let (file, asks) = match repository_secrets::asked(&token, &repository).await? {
        Asked::NoFile => (json!({ "state": "none" }), Vec::new()),
        Asked::Invalid(invalid) => (json!({ "state": "invalid", "reason": invalid.reason() }), Vec::new()),
        Asked::Secrets(asks) => (json!({ "state": "read" }), asks),
    };
    let asked: Vec<Value> = asks
        .iter()
        .map(|ask| {
            json!({
                "name": ask.name,
                "description": ask.description,
                "required": ask.required,
                "value": value_of(stored.remove(ask.name.as_str()).as_ref()),
            })
        })
        .collect();
    let others: Vec<Value> = stored
        .values()
        .map(|secret| json!({ "name": secret.name, "value": value_of(Some(secret)) }))
        .collect();
    let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();

    Ok(inertia::render(
        "RepositorySecrets/Index",
        props! {
            repository => json!({
                "label": repository.to_string(),
                "path": format!("/{repository}/secrets"),
                "github_url": format!("{web}/{repository}"),
            }),
            file => file,
            asked => asked,
            others => others,
        },
    ))
}

#[laravel::input]
#[validate(authenticated)]
pub struct SecretValue {
    #[validate(required)]
    name: String,
    #[validate(required)]
    value: String,
}

/// Sets or replaces one secret's value.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo)): Params<(String, String)>,
    Valid(form): Valid<SecretValue>,
) -> laravel::Result<Redirect> {
    let (repository, _) = admin_of(&user, &session, &owner, &repo).await?;
    let name = match SecretName::parse(&form.name) {
        Ok(name) => name,
        Err(refused) => invalid!(name => refused.reason().trim_start_matches("[secrets] ").to_owned()),
    };
    if form.value.len() > MAX_VALUE_BYTES {
        invalid!(value => format!("A value may be at most {} KiB.", MAX_VALUE_BYTES / 1024));
    }
    if !repository_secrets::redactable(&form.value) {
        invalid!(value => format!(
            "A value needs at least {MIN_LINE_CHARS} characters on each line, so a Launch's log can hide it."
        ));
    }

    repository_secrets::set(&repository, &name, &form.value, &user).await?;

    Ok(Redirect::to(format!("/{repository}/secrets")).with("status", format!("{name} is set.")))
}

/// Removes one secret's value.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo, name)): Params<(String, String, String)>,
) -> laravel::Result<Redirect> {
    let (repository, _) = admin_of(&user, &session, &owner, &repo).await?;
    let status = if repository_secrets::remove(&repository, &name).await? {
        format!("{name} has no value now.")
    } else {
        format!("{name} had no value.")
    };

    Ok(Redirect::to(format!("/{repository}/secrets")).with("status", status))
}

/// The repository, when it is the Launch Project's organization's and the person is an admin of
/// it on GitHub, asked now. Someone who cannot read it gets a `404`, like a repository that does
/// not exist; someone who can read it but is no admin gets a `403`.
async fn admin_of(
    user: &User,
    session: &Session,
    owner: &str,
    repo: &str,
) -> laravel::Result<(Repository, laravel::auth::social::Token)> {
    let repository: Repository = format!("{owner}/{repo}").parse().map_err(|_| laravel::abort(404))?;
    let config = laravel::config();
    let org = config.section::<GitHub>().org.as_deref().unwrap_or_default();
    if !repository.owner().eq_ignore_ascii_case(org) {
        return Err(laravel::abort(404));
    }

    let token = github::token(session, user)?;
    match github::repository_access(&token, &repository).await? {
        RepositoryAccess::Admin => Ok((repository, token)),
        RepositoryAccess::Write | RepositoryAccess::Read => Err(laravel::abort_with(
            403,
            format!("Only an admin of {repository} on GitHub may set its secrets."),
        )),
        RepositoryAccess::None => Err(laravel::abort(404)),
    }
}
