//! Repository secrets: values a repository's admins enter in the Kitchen, handed to that
//! repository's Boxes at Launch. A value leaves the Kitchen only on a Box's stdin.

use laravel::auth::social::Token;
use laravel::model::{create, update};

use crate::actions::github::{self, Repository};
use crate::actions::launch::{InvalidKitchenSetup, KitchenSetup, SecretAsk, SecretName};
use crate::models::{RepositorySecret, User};

/// The longest value the page takes. A secret is a key or a token, not a file.
pub const MAX_VALUE_BYTES: usize = 64 * 1024;

/// The job log hides a secret line by line and leaves lines shorter than this alone, so that
/// short words in a tool's output stay readable (`JobLog::redact`). A value must be one it hides.
pub const MIN_LINE_CHARS: usize = 8;

pub fn redactable(value: &str) -> bool {
    let mut lines = value.lines().map(str::trim).filter(|line| !line.is_empty()).peekable();

    lines.peek().is_some() && lines.all(|line| line.len() >= MIN_LINE_CHARS)
}

/// GitHub compares owners and names without case, so the Kitchen keys a secret the same way.
fn key(repository: &Repository) -> (String, String) {
    (
        repository.owner().to_ascii_lowercase(),
        repository.name().to_ascii_lowercase(),
    )
}

/// The repository's secrets that have a value, by name.
pub async fn stored(repository: &Repository) -> laravel::Result<Vec<RepositorySecret>> {
    let (owner, repo) = key(repository);

    RepositorySecret::query()
        .filter(RepositorySecret::owner.eq(owner))
        .filter(RepositorySecret::repo.eq(repo))
        .order_by(RepositorySecret::name.asc())
        .get()
        .await
}

/// Sets or replaces a value.
pub async fn set(repository: &Repository, name: &SecretName, value: &str, by: &User) -> laravel::Result<()> {
    let (owner, repo) = key(repository);
    let existing = RepositorySecret::query()
        .filter(RepositorySecret::owner.eq(&owner))
        .filter(RepositorySecret::repo.eq(&repo))
        .filter(RepositorySecret::name.eq(name.as_str()))
        .first()
        .await?;
    match existing {
        Some(mut secret) => {
            update!(secret {
                value: value,
                set_by: by.id,
                set_at: laravel::now(),
            })
            .await?;
        }
        None => {
            create!(RepositorySecret {
                owner: owner,
                repo: repo,
                name: name.as_str(),
                value: value,
                set_by: by.id,
                set_at: laravel::now(),
            })
            .await?;
        }
    }

    Ok(())
}

/// Removes a value. `false` when there was none.
pub async fn remove(repository: &Repository, name: &str) -> laravel::Result<bool> {
    let (owner, repo) = key(repository);
    let removed = RepositorySecret::query()
        .filter(RepositorySecret::owner.eq(owner))
        .filter(RepositorySecret::repo.eq(repo))
        .filter(RepositorySecret::name.eq(name))
        .delete()
        .await?;

    Ok(removed > 0)
}

/// What the repository's `kitchen-setup.toml` on its default branch asks for.
pub enum Asked {
    NoFile,
    Invalid(InvalidKitchenSetup),
    Secrets(Vec<SecretAsk>),
}

pub async fn asked(token: &Token, repository: &Repository) -> laravel::Result<Asked> {
    let Some(text) = github::file(token, repository, "kitchen-setup.toml", None).await? else {
        return Ok(Asked::NoFile);
    };

    Ok(match KitchenSetup::parse(&text) {
        Ok(setup) => Asked::Secrets(setup.secrets),
        Err(invalid) => Asked::Invalid(invalid),
    })
}

/// The values a Launch hands to the Box, and the asked-for secrets that have none.
pub struct ForLaunch {
    pub values: Vec<(SecretName, String)>,
    pub missing: Vec<SecretAsk>,
}

impl ForLaunch {
    pub fn missing_required(&self) -> impl Iterator<Item = &SecretAsk> {
        self.missing.iter().filter(|ask| ask.required)
    }
}

pub async fn for_launch(repository: &Repository, asks: &[SecretAsk]) -> laravel::Result<ForLaunch> {
    let mut stored = stored(repository).await?;
    let mut values = Vec::new();
    let mut missing = Vec::new();
    for ask in asks {
        match stored.iter().position(|secret| secret.name == ask.name.as_str()) {
            Some(index) => {
                let secret = stored.swap_remove(index);
                values.push((ask.name.clone(), secret.value.into_inner()));
            }
            None => missing.push(ask.clone()),
        }
    }

    Ok(ForLaunch { values, missing })
}

/// Where a repository admin sets the repository's secrets.
pub fn page_url(repository: &Repository) -> String {
    format!(
        "{}/{repository}/secrets",
        laravel::config().app.url.trim_end_matches('/')
    )
}
