use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde_json::json;

use crate::actions::github::GitHubSource;
use crate::actions::repository_secrets::{self, Refused, admin_of};
use crate::models::User;

/// The secrets a repository asks for, which of them have a value, here or in the Kitchen's
/// 1Password vault, and the forms to set or remove one. Never a value.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo)): Params<(String, String)>,
) -> laravel::Result<Page> {
    let (repository, token) = admin_of(GitHubSource::Session(&session), &user, &owner, &repo).await?;
    let listing = repository_secrets::listing(&token, &repository).await?;
    let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();

    Ok(inertia::render(
        "RepositorySecrets/Index",
        props! {
            repository => json!({
                "label": repository.to_string(),
                "path": format!("/{repository}/secrets"),
                "github_url": format!("{web}/{repository}"),
            }),
            file => json!(listing.file),
            asked => json!(listing.asked),
            others => json!(listing.others),
            waiting => listing.waiting,
            one_password => json!(listing.one_password),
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
    let (repository, _) = admin_of(GitHubSource::Session(&session), &user, &owner, &repo).await?;
    let name = match repository_secrets::set_checked(&repository, &form.name, &form.value, &user).await? {
        Ok(name) => name,
        Err(Refused::Name(message)) => invalid!(name => message),
        Err(Refused::Value(message)) => invalid!(value => message),
    };

    Ok(Redirect::to(format!("/{repository}/secrets")).with("status", format!("{name} is set.")))
}

/// Removes one secret's value.
pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo, name)): Params<(String, String, String)>,
) -> laravel::Result<Redirect> {
    let (repository, _) = admin_of(GitHubSource::Session(&session), &user, &owner, &repo).await?;
    let status = if repository_secrets::remove(&repository, &name).await? {
        format!("{name} has no value now.")
    } else {
        format!("{name} had no value.")
    };

    Ok(Redirect::to(format!("/{repository}/secrets")).with("status", status))
}
