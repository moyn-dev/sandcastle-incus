//! Repository secrets: values a repository's admins enter in the Kitchen, handed to that
//! repository's Boxes at Launch. A value leaves the Kitchen only on a Box's stdin.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use laravel::auth::social::Token;
use laravel::db;
use laravel::model::{create, update};
use serde::Serialize;

use std::time::Duration;

use crate::actions::github::{
    self, GitHubSource, GitHubTokenNeeded, RateLimited, Repository, RepositoryAccess, ResolvedRepository, ServerError,
};
use crate::actions::github_app;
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

/// The repository GitHub has under this name now, when it is the Launch Project's organization's
/// and the person is an admin of it on GitHub, asked now, with the token it was asked with.
/// Someone who cannot read it gets a `404`, like a repository that does not exist; someone who can
/// read it but is no admin gets a `403`.
pub async fn admin_of(
    source: GitHubSource<'_>,
    user: &User,
    owner: &str,
    repo: &str,
) -> laravel::Result<(ResolvedRepository, Token)> {
    let named: Repository = format!("{owner}/{repo}").parse().map_err(|_| laravel::abort(404))?;
    let config = laravel::config();
    let org = config.section::<GitHub>().org.as_deref().unwrap_or_default();
    if !named.owner().eq_ignore_ascii_case(org) {
        return Err(laravel::abort(404));
    }

    let token = source.token(user).await?;
    let Some((repository, access)) = github::resolve(&token, &named).await? else {
        return Err(laravel::abort(404));
    };
    // GitHub follows an old name to where the repository is now, which may be elsewhere.
    if !repository.repository().owner().eq_ignore_ascii_case(org) {
        return Err(laravel::abort(404));
    }
    match access {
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
    repository: &ResolvedRepository,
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

pub async fn listing(token: &Token, repository: &ResolvedRepository) -> laravel::Result<Listing> {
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

    let (file, asks) = match asked(token, repository.repository()).await? {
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

/// GitHub compares owners and names without case, so the Kitchen keeps a name the same way.
fn key(repository: &Repository) -> (String, String) {
    (
        repository.owner().to_ascii_lowercase(),
        repository.name().to_ascii_lowercase(),
    )
}

/// Makes the names on a repository's rows agree with what GitHub just answered: they follow a
/// rename. Every function that takes a [`ResolvedRepository`] starts here.
///
/// It gives no row an id. A row from before the Kitchen stored the id has none, and a request
/// knows only which repository has the row's name now, not which had it when the value was set:
/// an older repository that was renamed into a vacated name would take the values of the one
/// that left (#338). Only [`backfill`] gives a row an id.
///
/// It reads first and writes only when a name has to change, so a request for a repository whose
/// rows are in order takes no write lock.
async fn claim(repository: &ResolvedRepository) -> laravel::Result<()> {
    let id = repository.id();
    let (owner, repo) = key(repository.repository());
    let (owner, repo) = (owner.as_str(), repo.as_str());

    let renamed = RepositorySecret::query()
        .filter(
            RepositorySecret::repository_id.eq(id)
                & (RepositorySecret::owner.ne(owner) | RepositorySecret::repo.ne(repo)),
        )
        .first()
        .await?
        .is_some();
    if !renamed {
        return Ok(());
    }

    db::query!(
        "UPDATE repository_secrets SET owner = {owner}, repo = {repo} \
         WHERE repository_id = {id} AND (owner <> {owner} OR repo <> {repo})"
    )
    .update()
    .await?;

    Ok(())
}

/// What became of a row that [`adopt`] was asked to give to a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Adopted {
    /// The row is the repository's now.
    Placed,
    /// The repository holds a value of the secret that was set later, so the row went.
    Superseded,
    /// The row or the held value changed after it was read. Nothing was written.
    Untouched,
}

/// Gives a row without an id to a repository, which may already hold a value of the same secret:
/// `held`, as it was read before. Of the two, the one set last stays. A repository that was
/// renamed twice before the Kitchen stored ids has a row under each old name, and the first one
/// it took is not the newer for that.
///
/// Every statement names what it expects to find, so this is safe beside a Kitchen that serves.
/// A row that got an id since, or a held value that an admin set again since, is left alone, and
/// the next run decides from what is there then.
async fn adopt(
    row: &RepositorySecret,
    held: Option<&RepositorySecret>,
    repository: &ResolvedRepository,
) -> laravel::Result<Adopted> {
    let id = repository.id();
    let (owner, repo) = key(repository.repository());
    let (row_id, name) = (row.id, row.name.as_str());

    db::transaction(async |_tx| {
        match held {
            Some(held) if held.set_at >= row.set_at => {
                let removed =
                    db::query!("DELETE FROM repository_secrets WHERE id = {row_id} AND repository_id IS NULL")
                        .delete()
                        .await?;

                return Ok(if removed > 0 {
                    Adopted::Superseded
                } else {
                    Adopted::Untouched
                });
            }
            Some(held) => {
                let (held_id, held_set_at) = (held.id, held.set_at);
                db::query!(
                    "DELETE FROM repository_secrets WHERE id = {held_id} AND set_at = {held_set_at} \
                     AND EXISTS (SELECT 1 FROM repository_secrets AS waiting \
                     WHERE waiting.id = {row_id} AND waiting.repository_id IS NULL)"
                )
                .delete()
                .await?;
            }
            None => {}
        }
        let placed = db::query!(
            "UPDATE repository_secrets SET repository_id = {id}, owner = {owner}, repo = {repo} \
             WHERE id = {row_id} AND repository_id IS NULL \
             AND NOT EXISTS (SELECT 1 FROM repository_secrets AS held \
             WHERE held.repository_id = {id} AND held.name = {name})"
        )
        .update()
        .await?;

        Ok(if placed > 0 {
            Adopted::Placed
        } else {
            Adopted::Untouched
        })
    })
    .await
}

/// What one run of [`backfill`] found under one name that rows without an id carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfilledName {
    /// The name on the rows, `owner/name` in lower case.
    pub name: String,
    pub outcome: Backfilled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backfilled {
    /// GitHub has a repository under the name, or follows the name to one.
    Found {
        repository: ResolvedRepository,
        /// Rows that are the repository's now.
        placed: u64,
        /// Rows that went, because the repository holds a later value of their secret.
        superseded: u64,
        /// Rows that were set before the repository was created. They are leftovers.
        older: u64,
    },
    /// GitHub has no repository under the name. The rows are leftovers.
    NoRepository { rows: u64 },
    /// GitHub could not be asked, and why. The rows wait for the next run.
    Waiting { rows: u64, why: String },
}

/// Gives every row from before the Kitchen stored GitHub's repository id the id of the repository
/// that GitHub has under the row's name now, asked with the Kitchen's own App (#338). GitHub
/// follows a name that a repository had before to that repository, so a row that was stored under
/// an old name goes to the repository that was renamed. `kitchen secrets:backfill` runs it, and
/// `sc-adm kitchen deploy` and `sc-adm update` run that after the migrations.
///
/// A row gets an answer once:
///
/// - GitHub has a repository under the name that existed when the value was set: the row is that
///   repository's from then on ([`adopt`]).
/// - That repository was created after the value was set: it took the name from an earlier one.
///   The row keeps no id and notes that repository's (`newer_repository_id`).
/// - GitHub has no repository under the name, and the App's installation reaches every
///   repository of the owner: the row notes when it was asked (`orphaned_at`).
///
/// The last two are leftovers ([`leftovers`]), and no later run asks about them again. So a
/// repository that is renamed into the name afterwards gets nothing, and a second run changes
/// nothing. A row waits, and the next run asks again, only when GitHub could not be asked: the
/// Kitchen has no App, the App is not installed on the owner or does not reach all of its
/// repositories, or GitHub failed.
///
/// It may run while the Kitchen serves, and twice at once: every statement names the state it
/// expects, and no request reads a row without an id.
pub async fn backfill() -> laravel::Result<Vec<BackfilledName>> {
    let waiting = RepositorySecret::query()
        .filter(
            RepositorySecret::repository_id.is_null()
                & RepositorySecret::newer_repository_id.is_null()
                & RepositorySecret::orphaned_at.is_null(),
        )
        .order_by(RepositorySecret::id.asc())
        .get()
        .await?;
    let mut by_name: BTreeMap<(String, String), Vec<RepositorySecret>> = BTreeMap::new();
    for row in waiting {
        by_name
            .entry((row.owner.clone(), row.repo.clone()))
            .or_default()
            .push(row);
    }

    let mut readers: BTreeMap<String, Option<github_app::RepositoryReader>> = BTreeMap::new();
    let mut names = Vec::new();
    for ((owner, repo), rows) in by_name {
        let name = format!("{owner}/{repo}");
        let reader = match readers.entry(owner.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(reader_of(&owner).await),
        };
        let outcome = match backfill_name(reader.as_ref(), &name, &rows).await {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::warn!(%name, %error, "GitHub did not say which repository has this name, so its secrets from before the id wait");
                Backfilled::Waiting {
                    rows: rows.len() as u64,
                    why: format!("GitHub did not say which repository has the name ({error})."),
                }
            }
        };
        names.push(BackfilledName { name, outcome });
    }

    Ok(names)
}

/// A failure to get the App's token for an owner is that owner's, and the names of the other
/// owners are still asked about.
async fn reader_of(owner: &str) -> Option<github_app::RepositoryReader> {
    if github::is_simulated() {
        return None;
    }
    match github_app::repository_reader(owner).await {
        Ok(reader) => reader,
        Err(error) => {
            tracing::warn!(%owner, %error, "the Kitchen's GitHub App got no token to ask about this owner's repositories");
            None
        }
    }
}

async fn backfill_name(
    reader: Option<&github_app::RepositoryReader>,
    name: &str,
    rows: &[RepositorySecret],
) -> laravel::Result<Backfilled> {
    let count = rows.len() as u64;
    let waiting = |why: String| Ok(Backfilled::Waiting { rows: count, why });
    let Some(reader) = reader else {
        return waiting(if github::is_simulated() {
            "GitHub is simulated here, so there is no GitHub App to ask.".to_owned()
        } else {
            "The Kitchen has no GitHub App that is installed on the owner and gives it a token.".to_owned()
        });
    };
    let Ok(named) = name.parse::<Repository>() else {
        return waiting("The name is not of the form owner/name.".to_owned());
    };

    let repository = match reader.named(&named).await? {
        github_app::Named::Repository(repository) => repository,
        github_app::Named::Unseen => {
            return waiting(
                "The Kitchen's GitHub App is installed on selected repositories and sees none of this name.".to_owned(),
            );
        }
        github_app::Named::Nothing => {
            let now = laravel::now();
            let mut orphaned = 0;
            for row in rows {
                let row_id = row.id;
                orphaned += db::query!(
                    "UPDATE repository_secrets SET orphaned_at = {now} WHERE id = {row_id} \
                     AND repository_id IS NULL AND newer_repository_id IS NULL AND orphaned_at IS NULL"
                )
                .update()
                .await?;
            }

            return Ok(Backfilled::NoRepository { rows: orphaned });
        }
    };

    let id = repository.id();
    let (mut placed, mut superseded, mut older) = (0, 0, 0);
    for row in rows {
        if repository.created_at() > row.set_at {
            let row_id = row.id;
            older += db::query!(
                "UPDATE repository_secrets SET newer_repository_id = {id} WHERE id = {row_id} \
                 AND repository_id IS NULL AND newer_repository_id IS NULL AND orphaned_at IS NULL"
            )
            .update()
            .await?;
            continue;
        }
        // An admin who sets the secret between the read and the write leaves the row untouched.
        // The second look finds that value held, and decides against it.
        for _ in 0..2 {
            let held = RepositorySecret::query()
                .filter(RepositorySecret::repository_id.eq(id) & RepositorySecret::name.eq(row.name.as_str()))
                .first()
                .await?;
            match adopt(row, held.as_ref(), &repository).await? {
                Adopted::Placed => placed += 1,
                Adopted::Superseded => superseded += 1,
                Adopted::Untouched => continue,
            }
            break;
        }
    }

    Ok(Backfilled::Found {
        repository,
        placed,
        superseded,
        older,
    })
}

/// The rows no repository has: each is from before the Kitchen stored the id and has none. No
/// page shows them and no Launch hands them over. An operator lists them with
/// `kitchen secrets:leftovers`, which tells the three kinds apart: a row whose name has a newer
/// repository (`newer_repository_id`), a row whose name has none (`orphaned_at`), and a row that
/// still waits for [`backfill`].
pub async fn leftovers() -> laravel::Result<Vec<RepositorySecret>> {
    RepositorySecret::query()
        .filter(RepositorySecret::repository_id.is_null())
        .order_by(RepositorySecret::owner.asc())
        .order_by(RepositorySecret::repo.asc())
        .order_by(RepositorySecret::name.asc())
        .get()
        .await
}

/// Removes the leftovers under a name that [`backfill`] gave to nobody, and says how many there
/// were. A row that still waits for the backfill may be somebody's, and stays.
pub async fn remove_leftovers(repository: &Repository) -> laravel::Result<u64> {
    let (owner, repo) = key(repository);

    RepositorySecret::query()
        .filter(
            RepositorySecret::repository_id.is_null()
                & (RepositorySecret::newer_repository_id.is_not_null() | RepositorySecret::orphaned_at.is_not_null())
                & RepositorySecret::owner.eq(owner)
                & RepositorySecret::repo.eq(repo),
        )
        .delete()
        .await
}

/// The repository's secrets that have a value, by name.
pub async fn stored(repository: &ResolvedRepository) -> laravel::Result<Vec<RepositorySecret>> {
    claim(repository).await?;

    RepositorySecret::query()
        .filter(RepositorySecret::repository_id.eq(repository.id()))
        .order_by(RepositorySecret::name.asc())
        .get()
        .await
}

/// The rows that carry this name, whichever repository they belong to, claimed or not. For
/// hiding values only: a Box and an archive know their repository by name, and
/// hiding one value too many costs nothing. Never hand a value out from here.
pub async fn stored_under_name(repository: &Repository) -> laravel::Result<Vec<RepositorySecret>> {
    let (owner, repo) = key(repository);

    RepositorySecret::query()
        .filter(RepositorySecret::owner.eq(owner))
        .filter(RepositorySecret::repo.eq(repo))
        .get()
        .await
}

/// Sets or replaces a value.
pub async fn set(repository: &ResolvedRepository, name: &SecretName, value: &str, by: &User) -> laravel::Result<()> {
    claim(repository).await?;

    let (owner, repo) = key(repository.repository());
    let mut tries = 0;
    loop {
        tries += 1;
        let existing = RepositorySecret::query()
            .filter(RepositorySecret::repository_id.eq(repository.id()))
            .filter(RepositorySecret::name.eq(name.as_str()))
            .first()
            .await?;
        if let Some(mut secret) = existing {
            update!(secret {
                value: value,
                set_by: by.id,
                set_at: laravel::now(),
            })
            .await?;

            return Ok(());
        }
        let created = create!(RepositorySecret {
            repository_id: Some(repository.id()),
            owner: owner.as_str(),
            repo: repo.as_str(),
            name: name.as_str(),
            value: value,
            set_by: by.id,
            set_at: laravel::now(),
        })
        .await;
        match created {
            Ok(_) => return Ok(()),
            // The backfill, or another admin, gave the repository this secret since the read.
            // The second look finds that row and replaces its value.
            Err(error) if tries == 1 && db::is_unique_violation(&error) => {}
            Err(error) => return Err(error),
        }
    }
}

/// Removes a value. `false` when there was none.
pub async fn remove(repository: &ResolvedRepository, name: &str) -> laravel::Result<bool> {
    claim(repository).await?;

    let removed = RepositorySecret::query()
        .filter(RepositorySecret::repository_id.eq(repository.id()))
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
    /// GitHub gave no answer about the repository, which is never an allow.
    Unanswered(Unanswered),
}

/// Why GitHub gave no answer about a repository. Each has another way out for the launcher, so a
/// Launch names the one it met.
pub enum Unanswered {
    /// No response arrived, or GitHub answered with a server error each time it was asked.
    Outage,
    /// The launcher's token has used up its requests.
    RateLimited(RateLimited),
    /// GitHub no longer takes the launcher's token. A new Launch gets a new one.
    TokenExpired,
}

impl Unanswered {
    /// The failure of a question to GitHub, when it is one of these. Any other failure is
    /// unexpected, and stays an error.
    fn of(error: &laravel::Error) -> Option<Self> {
        if github::is_outage(error) {
            Some(Self::Outage)
        } else if let Some(limit) = error.downcast_ref::<RateLimited>() {
            Some(Self::RateLimited(limit.clone()))
        } else if error.is::<GitHubTokenNeeded>() {
            Some(Self::TokenExpired)
        } else {
            None
        }
    }
}

/// How often a Launch asks GitHub which repository a name means when GitHub answers with a
/// server error, and how long it waits in between. One such answer is common and gone a moment
/// later, and a Launch that stops is not run again by the queue.
const RESOLVE_TRIES: u32 = 3;
const RESOLVE_PAUSE: Duration = Duration::from_secs(1);

async fn resolve_patiently(
    token: &Token,
    repository: &Repository,
) -> laravel::Result<Option<(ResolvedRepository, RepositoryAccess)>> {
    let mut tries = 1;
    loop {
        match github::resolve(token, repository).await {
            Err(error) if error.is::<ServerError>() && tries < RESOLVE_TRIES => {
                tracing::warn!(%repository, %error, tries, "GitHub failed to say which repository this is, asking again");
                tries += 1;
                tokio::time::sleep(RESOLVE_PAUSE).await;
            }
            answer => return answer,
        }
    }
}

impl ForLaunch {
    pub fn missing_required(&self) -> impl Iterator<Item = &SecretAsk> {
        self.missing.iter().filter(|ask| ask.required)
    }
}

/// What a Launch by the person behind `token` hands over. The values are for people who can write
/// to the repository (#296): a Launch takes read access only, and a Box's launcher has a shell on
/// it. GitHub is asked now which repository the name means and what the launcher may do with it,
/// and only when the Launch asks for a secret. Without GitHub's answer the Kitchen does not know
/// whose values these would be, so the Box gets none, and the Launch stops when one is required
/// (`launch::run`). A server error is asked about again first. Why there was no answer comes back
/// as [`Unanswered`]; a failure that is none of its cases is an error.
pub async fn for_launch(token: &Token, repository: &Repository, asks: &[SecretAsk]) -> laravel::Result<ForLaunch> {
    if asks.is_empty() {
        return Ok(ForLaunch {
            values: Vec::new(),
            missing: Vec::new(),
            withheld: None,
        });
    }
    let unknown = |why| ForLaunch {
        values: Vec::new(),
        missing: Vec::new(),
        withheld: Some(Withheld {
            names: asks.iter().map(|ask| ask.name.clone()).collect(),
            why,
        }),
    };
    let (resolved, access) = match resolve_patiently(token, repository).await {
        Ok(Some(answer)) => answer,
        Ok(None) => return Ok(unknown(NoWriteAccess::Denied)),
        Err(error) => {
            let Some(why) = Unanswered::of(&error) else {
                return Err(error);
            };
            tracing::warn!(%repository, %error, "GitHub did not say which repository this is or whether the launcher can write, so the Box gets no repository secret");
            return Ok(unknown(NoWriteAccess::Unanswered(why)));
        }
    };

    let mut stored = stored(&resolved).await?;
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
    if values.is_empty() || access >= RepositoryAccess::Write {
        return Ok(ForLaunch {
            values,
            missing,
            withheld: None,
        });
    }

    Ok(ForLaunch {
        values: Vec::new(),
        missing,
        withheld: Some(Withheld {
            names: values.into_iter().map(|(name, _)| name).collect(),
            why: NoWriteAccess::Denied,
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
