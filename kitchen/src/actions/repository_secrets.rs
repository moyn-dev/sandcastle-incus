//! Repository secrets: values a repository's admins enter in the Kitchen, handed to that
//! repository's Boxes at Launch. A value leaves the Kitchen only on a Box's stdin.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use laravel::auth::social::Token;
use laravel::model::{create, update};
use serde::Serialize;

use crate::actions::github::{self, GitHubSource, Repository, RepositoryAccess};
use crate::actions::launch::{InvalidKitchenSetup, KitchenSetup, SecretAsk, SecretName};
use crate::config::github::GitHub;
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

/// The repository, when it is the Launch Project's organization's and the person is an admin of
/// it on GitHub, asked now, with the token it was asked with. Someone who cannot read it gets a
/// `404`, like a repository that does not exist; someone who can read it but is no admin gets a
/// `403`.
pub async fn admin_of(
    source: GitHubSource<'_>,
    user: &User,
    owner: &str,
    repo: &str,
) -> laravel::Result<(Repository, Token)> {
    let repository: Repository = format!("{owner}/{repo}").parse().map_err(|_| laravel::abort(404))?;
    let config = laravel::config();
    let org = config.section::<GitHub>().org.as_deref().unwrap_or_default();
    if !repository.owner().eq_ignore_ascii_case(org) {
        return Err(laravel::abort(404));
    }

    let token = source.token(user).await?;
    match github::repository_access(&token, &repository).await? {
        RepositoryAccess::Admin => Ok((repository, token)),
        RepositoryAccess::Write | RepositoryAccess::Read => Err(laravel::abort_with(
            403,
            format!("Only an admin of {repository} on GitHub may set its secrets."),
        )),
        RepositoryAccess::None => Err(laravel::abort(404)),
    }
}

/// A name or value the Kitchen does not take, and why, in words for the person who sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    Name(String),
    Value(String),
}

impl Refused {
    /// The input that was refused: `name` or `value`.
    pub fn field(&self) -> &'static str {
        match self {
            Self::Name(_) => "name",
            Self::Value(_) => "value",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Name(message) | Self::Value(message) => message,
        }
    }
}

/// Sets or replaces a value after the checks the page and `sc` share: a name a repository may
/// ask for, a value of at most [`MAX_VALUE_BYTES`], and one the job log can hide. Nothing is
/// stored when a check refuses.
pub async fn set_checked(
    repository: &Repository,
    name: &str,
    value: &str,
    by: &User,
) -> laravel::Result<Result<SecretName, Refused>> {
    let name = match SecretName::parse(name) {
        Ok(name) => name,
        Err(refused) => {
            return Ok(Err(Refused::Name(
                refused.reason().trim_start_matches("[secrets] ").to_owned(),
            )));
        }
    };
    if value.len() > MAX_VALUE_BYTES {
        return Ok(Err(Refused::Value(format!(
            "A value may be at most {} KiB.",
            MAX_VALUE_BYTES / 1024
        ))));
    }
    if !redactable(value) {
        return Ok(Err(Refused::Value(format!(
            "A value needs at least {MIN_LINE_CHARS} characters on each line, so a Launch's log can hide it."
        ))));
    }

    set(repository, &name, value, by).await?;

    Ok(Ok(name))
}

/// What the secrets page and `sc kitchen secret list` show of a repository: the secrets its
/// `kitchen-setup.toml` asks for, the others that have a value, and who set each value when.
/// Never a value.
#[derive(Debug, Serialize)]
pub struct Listing {
    pub file: FileState,
    pub asked: Vec<AskedSecret>,
    pub others: Vec<OtherSecret>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum FileState {
    None,
    Invalid { reason: String },
    Read,
}

#[derive(Debug, Serialize)]
pub struct AskedSecret {
    pub name: SecretName,
    pub description: String,
    pub required: bool,
    pub value: Option<SetValue>,
}

#[derive(Debug, Serialize)]
pub struct OtherSecret {
    pub name: String,
    pub value: SetValue,
}

/// That a secret has a value: who set it, and when. Not the value.
#[derive(Debug, Serialize)]
pub struct SetValue {
    pub set_by: String,
    pub set_at: String,
}

pub async fn listing(token: &Token, repository: &Repository) -> laravel::Result<Listing> {
    let mut setters: BTreeMap<u64, String> = BTreeMap::new();
    let mut values: BTreeMap<String, SetValue> = BTreeMap::new();
    for secret in stored(repository).await? {
        let set_by = match setters.entry(secret.set_by) {
            Entry::Occupied(entry) => entry.get().clone(),
            Entry::Vacant(entry) => {
                let login = User::find(secret.set_by)
                    .await?
                    .map_or_else(String::new, |user| user.login);
                entry.insert(login).clone()
            }
        };
        values.insert(
            secret.name,
            SetValue {
                set_by,
                set_at: secret.set_at.to_string(),
            },
        );
    }

    let (file, asks) = match asked(token, repository).await? {
        Asked::NoFile => (FileState::None, Vec::new()),
        Asked::Invalid(invalid) => (
            FileState::Invalid {
                reason: invalid.reason().to_owned(),
            },
            Vec::new(),
        ),
        Asked::Secrets(asks) => (FileState::Read, asks),
    };
    let asked = asks
        .into_iter()
        .map(|ask| AskedSecret {
            value: values.remove(ask.name.as_str()),
            name: ask.name,
            description: ask.description,
            required: ask.required,
        })
        .collect();
    let others = values
        .into_iter()
        .map(|(name, value)| OtherSecret { name, value })
        .collect();

    Ok(Listing { file, asked, others })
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

/// The values a Launch hands to the Box, the asked-for secrets that have none, and the ones that
/// have a value the Box does not get.
pub struct ForLaunch {
    pub values: Vec<(SecretName, String)>,
    pub missing: Vec<SecretAsk>,
    pub withheld: Option<Withheld>,
}

/// The secrets a Launch keeps back, by name, and why.
pub struct Withheld {
    pub names: Vec<SecretName>,
    pub why: NoWriteAccess,
}

pub enum NoWriteAccess {
    /// GitHub says the launcher cannot write to the repository.
    Denied,
    /// GitHub did not answer, which is never an allow.
    Unanswered,
}

impl ForLaunch {
    pub fn missing_required(&self) -> impl Iterator<Item = &SecretAsk> {
        self.missing.iter().filter(|ask| ask.required)
    }
}

/// What a Launch by the person behind `token` hands over. The values are for people who can write
/// to the repository (#296): a Launch takes read access only, and a Box's launcher has a shell on
/// it. GitHub is asked now, and only when there is a value to hand over.
pub async fn for_launch(token: &Token, repository: &Repository, asks: &[SecretAsk]) -> laravel::Result<ForLaunch> {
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
    if values.is_empty() {
        return Ok(ForLaunch {
            values,
            missing,
            withheld: None,
        });
    }

    let why = match github::repository_access(token, repository).await {
        Ok(access) if access >= RepositoryAccess::Write => {
            return Ok(ForLaunch {
                values,
                missing,
                withheld: None,
            });
        }
        Ok(_) => NoWriteAccess::Denied,
        Err(error) => {
            tracing::warn!(%repository, %error, "GitHub did not say whether a launcher can write, so the Box gets no repository secret");
            NoWriteAccess::Unanswered
        }
    };

    Ok(ForLaunch {
        values: Vec::new(),
        missing,
        withheld: Some(Withheld {
            names: values.into_iter().map(|(name, _)| name).collect(),
            why,
        }),
    })
}

/// Where a repository admin sets the repository's secrets.
pub fn page_url(repository: &Repository) -> String {
    format!(
        "{}/{repository}/secrets",
        laravel::config().app.url.trim_end_matches('/')
    )
}
