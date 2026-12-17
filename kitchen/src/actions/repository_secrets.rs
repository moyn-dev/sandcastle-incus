//! Repository secrets: values a repository's admins enter in the Kitchen, handed to that
//! repository's Boxes at Launch. A value leaves the Kitchen only on a Box's stdin.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use laravel::auth::social::Token;
use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::agent_sessions::index::{self, Stale};
use crate::actions::github::{self, GitHubSource, Repository, RepositoryAccess, ResolvedRepository};
use crate::actions::github_app::{self, BoxAccess};
use crate::actions::launch::{InvalidKitchenSetup, KitchenSetup, LeftOut, SecretAsk, SecretName};
use crate::actions::one_password::{self, Lacks};
use crate::config::github::GitHub;
use crate::models::{GivenFrom, RepositorySecret, User};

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
/// `kitchen-setup.toml` asks for, the others that have a value, who set each value when, and
/// whether the Kitchen's 1Password vault holds one. Never a value.
#[derive(Debug, Serialize)]
pub struct Listing {
    pub file: FileState,
    pub asked: Vec<AskedSecret>,
    pub others: Vec<OtherSecret>,
    /// Whether values from before the Kitchen stored GitHub's repository id are kept under the
    /// repository's name and wait for an operator ([`waiting_under`]).
    pub waiting: bool,
    /// Where the repository's values in 1Password go, when the Kitchen reads a vault.
    pub one_password: Option<OnePasswordItem>,
}

/// The item that holds a repository's values in the Kitchen's 1Password vault, as the page
/// names it so that whoever may edit the vault can make it.
#[derive(Debug, Serialize)]
pub struct OnePasswordItem {
    pub vault: String,
    pub title: String,
    pub id_label: &'static str,
    pub repository_id: u64,
}

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum FileState {
    None,
    Invalid {
        reason: String,
    },
    /// `left_out` names what this version does not know and leaves out, in the file's order. It is
    /// not sent when empty, so the answer for a file without unknowns stays as it was.
    Read {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        left_out: Vec<String>,
    },
}

#[derive(Debug, Serialize)]
pub struct AskedSecret {
    pub name: SecretName,
    pub description: String,
    pub required: bool,
    pub value: Option<SetValue>,
    /// Absent when the Kitchen reads no 1Password. With a stored `value` too, the stored value
    /// hides the one in 1Password.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_password: Option<InOnePassword>,
}

/// Whether the Kitchen's 1Password vault gives a Launch a value for an asked name, from the
/// labels of the repository's item. Never the value.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum InOnePassword {
    Holds,
    Lacks { why: String },
    Unanswered { why: String },
}

impl InOnePassword {
    fn of(holds: Result<(), Lacks>, repository: &ResolvedRepository, name: &str) -> Self {
        match holds {
            Ok(()) => Self::Holds,
            Err(lacks) if lacks.is_unanswered() => Self::Unanswered {
                why: lacks.why(repository, name),
            },
            Err(lacks) => Self::Lacks {
                why: lacks.why(repository, name),
            },
        }
    }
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
        Asked::Secrets { secrets, left_out } => (
            FileState::Read {
                left_out: left_out.iter().map(|left_out| left_out.name().to_owned()).collect(),
            },
            secrets,
        ),
    };
    let vault = one_password::vault();
    let item = match &vault {
        Some(vault) if !asks.is_empty() => Some(vault.labels(repository).await?),
        _ => None,
    };
    let asked = asks
        .into_iter()
        .map(|ask| AskedSecret {
            value: values.remove(ask.name.as_str()),
            one_password: item
                .as_ref()
                .map(|item| InOnePassword::of(item.holds(ask.name.as_str()), repository, ask.name.as_str())),
            name: ask.name,
            description: ask.description,
            required: ask.required,
        })
        .collect();
    let others = values
        .into_iter()
        .map(|(name, value)| OtherSecret { name, value })
        .collect();

    let waiting = !waiting_under(repository.repository()).await?.is_empty();

    Ok(Listing {
        file,
        asked,
        others,
        waiting,
        one_password: vault.map(|vault| OnePasswordItem {
            vault: vault.name().to_owned(),
            title: repository.repository().to_string(),
            id_label: one_password::ID_LABEL,
            repository_id: repository.id(),
        }),
    })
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
/// that left (#338). Only [`place_leftovers`] gives a row an id, on an operator's word.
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

    // The archives of the new name learn these values, in the same transaction.
    db::transaction(async |_tx| {
        db::query!(
            "UPDATE repository_secrets SET owner = {owner}, repo = {repo} \
             WHERE repository_id = {id} AND (owner <> {owner} OR repo <> {repo})"
        )
        .update()
        .await?;
        index::mark_stale(Stale::Repository(owner, repo)).await
    })
    .await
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
/// the caller looks again.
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
            "UPDATE repository_secrets SET repository_id = {id}, newer_repository_id = NULL, \
             owner = {owner}, repo = {repo} WHERE id = {row_id} AND repository_id IS NULL \
             AND NOT EXISTS (SELECT 1 FROM repository_secrets AS held \
             WHERE held.repository_id = {id} AND held.name = {name})"
        )
        .update()
        .await?;
        if placed > 0 {
            index::mark_stale(Stale::Repository(&owner, &repo)).await?;
        }

        Ok(if placed > 0 {
            Adopted::Placed
        } else {
            Adopted::Untouched
        })
    })
    .await
}

/// The rows without an id under one stored name, and what GitHub says about that name now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverName {
    /// The name on the rows, `owner/name` in lower case.
    pub name: String,
    pub answer: Answer,
    pub secrets: Vec<Leftover>,
}

/// One row without an id. Never its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub name: String,
    pub set_at: Timestamp,
    /// The login of who set it, or `user <id>` when the Kitchen has no such user any more.
    pub set_by: String,
}

/// What GitHub says now about a name that rows without an id carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// GitHub has a repository under the name, or follows the name to one.
    Repository(ResolvedRepository),
    /// The App reaches every repository of the owner, and none has the name.
    NoRepository,
    /// GitHub could not be asked, and why.
    CannotAsk(String),
}

/// What an operator can do with the rows under a name. It is worked out from GitHub's answer at
/// every listing and stored nowhere, so an answer that was wrong once, or has changed, binds
/// nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The repository existed when `placeable` of the values were set, so they may be its own.
    /// GitHub cannot say that they are: see [`place_leftovers`].
    Candidate {
        placeable: usize,
    },
    /// The repository was created after every value was set. None is its own.
    NewerRepository,
    /// GitHub follows the name to a repository of another owner.
    AnotherOwner,
    NoRepository,
    CannotAsk,
}

impl LeftoverName {
    pub fn verdict(&self) -> Verdict {
        match &self.answer {
            Answer::NoRepository => Verdict::NoRepository,
            Answer::CannotAsk(_) => Verdict::CannotAsk,
            Answer::Repository(repository) if !same_owner(&self.name, repository) => Verdict::AnotherOwner,
            Answer::Repository(repository) => {
                match self
                    .secrets
                    .iter()
                    .filter(|secret| existed(repository, secret.set_at))
                    .count()
                {
                    0 => Verdict::NewerRepository,
                    placeable => Verdict::Candidate { placeable },
                }
            }
        }
    }

    /// Whether GitHub followed the stored name to a repository that has another name today.
    pub fn redirected(&self) -> bool {
        matches!(&self.answer, Answer::Repository(repository) if !self.name.eq_ignore_ascii_case(&repository.repository().to_string()))
    }
}

/// A value set before the repository was created was set for an earlier repository of the name.
/// This is the one thing GitHub's answer proves about a row.
fn existed(repository: &ResolvedRepository, set_at: Timestamp) -> bool {
    repository.created_at() <= set_at
}

fn same_owner(stored: &str, repository: &ResolvedRepository) -> bool {
    stored
        .split_once('/')
        .is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(repository.repository().owner()))
}

/// The rows no repository has: each is from before the Kitchen stored GitHub's repository id and
/// has none. No page shows them and no Launch hands them over. This lists them by stored name
/// with what GitHub answers for the name now, asked with the Kitchen's own App, for
/// `kitchen secrets:leftovers`, which `sc-adm kitchen deploy` and `sc-adm update` print.
///
/// It writes nothing (#338). GitHub's answer for a name is the repository that has the name
/// today. The repository the value was set for may have left the name, and an older one may have
/// been renamed into it: the two look alike in every field GitHub returns. So an answer never
/// gives a row an id. An operator who knows the repositories does, with [`place_leftovers`].
pub async fn leftovers() -> laravel::Result<Vec<LeftoverName>> {
    let mut by_name: BTreeMap<(String, String), Vec<RepositorySecret>> = BTreeMap::new();
    for row in without_an_id(None).await? {
        by_name
            .entry((row.owner.clone(), row.repo.clone()))
            .or_default()
            .push(row);
    }

    let mut readers: BTreeMap<String, Result<github_app::RepositoryReader, String>> = BTreeMap::new();
    let mut setters: BTreeMap<u64, String> = BTreeMap::new();
    let mut names = Vec::new();
    for ((owner, repo), rows) in by_name {
        let name = format!("{owner}/{repo}");
        let reader = match readers.entry(owner.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(reader_of(&owner).await),
        };
        let answer = asked_about(reader.as_ref(), &name).await;
        let mut secrets = Vec::new();
        for row in rows {
            let set_by = match setters.entry(row.set_by) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => {
                    let login = User::find(row.set_by)
                        .await?
                        .map_or_else(|| format!("user {}", row.set_by), |user| user.login);
                    entry.insert(login).clone()
                }
            };
            secrets.push(Leftover {
                name: row.name,
                set_at: row.set_at,
                set_by,
            });
        }
        names.push(LeftoverName { name, answer, secrets });
    }

    Ok(names)
}

/// The rows without an id, all of them or the ones under one name.
async fn without_an_id(under: Option<&Repository>) -> laravel::Result<Vec<RepositorySecret>> {
    let mut rows = RepositorySecret::query().filter(RepositorySecret::repository_id.is_null());
    if let Some(repository) = under {
        let (owner, repo) = key(repository);
        rows = rows.filter(RepositorySecret::owner.eq(owner) & RepositorySecret::repo.eq(repo));
    }

    rows.order_by(RepositorySecret::owner.asc())
        .order_by(RepositorySecret::repo.asc())
        .order_by(RepositorySecret::name.asc())
        .get()
        .await
}

/// The App's token for an owner's repositories, or why there is none. A failure is that owner's,
/// and the names of the other owners are still asked about.
async fn reader_of(owner: &str) -> Result<github_app::RepositoryReader, String> {
    if github::is_simulated() {
        return Err("GitHub is simulated here, so there is no GitHub App to ask.".to_owned());
    }
    match github_app::repository_reader(owner).await {
        Ok(Some(reader)) => Ok(reader),
        Ok(None) => {
            Err("The Kitchen has no GitHub App that is installed on the owner and gives it a token.".to_owned())
        }
        Err(error) => {
            tracing::warn!(%owner, %error, "the Kitchen's GitHub App got no token to ask about this owner's repositories");
            Err(format!("GitHub gave the Kitchen's App no token ({error})."))
        }
    }
}

async fn asked_about(reader: Result<&github_app::RepositoryReader, &String>, name: &str) -> Answer {
    let reader = match reader {
        Ok(reader) => reader,
        Err(why) => return Answer::CannotAsk(why.clone()),
    };
    let Ok(named) = name.parse::<Repository>() else {
        return Answer::CannotAsk("The name is not of the form owner/name.".to_owned());
    };
    match reader.named(&named).await {
        Ok(github_app::Named::Repository(repository)) => Answer::Repository(repository),
        Ok(github_app::Named::Nothing) => Answer::NoRepository,
        Ok(github_app::Named::Unseen) => Answer::CannotAsk(
            "The Kitchen's GitHub App is installed on selected repositories and sees none of this name.".to_owned(),
        ),
        Err(error) => {
            tracing::warn!(%name, %error, "GitHub did not say which repository has this name");
            Answer::CannotAsk(format!("GitHub did not say which repository has the name ({error})."))
        }
    }
}

/// What [`place_leftovers`] did with the rows under a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub repository: ResolvedRepository,
    /// Rows that are the repository's now.
    pub placed: u64,
    /// Rows that went, because the repository holds a later value of their secret.
    pub superseded: u64,
    /// Rows that stay without an id: they were set before the repository was created.
    pub older: u64,
}

/// Why [`place_leftovers`] placed nothing, in words for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotPlaced(pub String);

/// Gives the rows without an id under `stored` to the repository GitHub numbers `id`, on the
/// word of an operator who read [`leftovers`] and knows that this repository is the one the
/// values were set for (`kitchen secrets:place-leftovers`). This is the one place a row gets an
/// id.
///
/// It asks GitHub again and places nothing unless the name still leads to `id`, in the owner the
/// rows are stored under. A row set before that repository was created stays: that much GitHub
/// does prove. `None` when no row waits under the name, so a second run changes nothing and asks
/// nothing. It is safe beside a Kitchen that serves ([`adopt`]).
pub async fn place_leftovers(stored: &Repository, id: u64) -> laravel::Result<Option<Result<Placed, NotPlaced>>> {
    let (owner, repo) = key(stored);
    let rows = without_an_id(Some(stored)).await?;
    if rows.is_empty() {
        return Ok(None);
    }

    let name = format!("{owner}/{repo}");
    let refused = |why: String| Ok(Some(Err(NotPlaced(why))));
    let repository = match asked_about(reader_of(&owner).await.as_ref(), &name).await {
        Answer::Repository(repository) => repository,
        Answer::NoRepository => return refused(format!("GitHub has no repository under {name} now.")),
        Answer::CannotAsk(why) => return refused(why),
    };
    if repository.id() != id {
        return refused(format!(
            "GitHub's repository under {name} is {} now, {repository}, not {id}.",
            repository.id()
        ));
    }
    if !same_owner(&name, &repository) {
        return refused(format!(
            "GitHub follows {name} to {repository}, which is another owner's."
        ));
    }

    let (mut placed, mut superseded, mut older) = (0, 0, 0);
    for row in &rows {
        if !existed(&repository, row.set_at) {
            older += 1;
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

    Ok(Some(Ok(Placed {
        repository,
        placed,
        superseded,
        older,
    })))
}

/// Removes every row without an id under a name, and says how many there were.
pub async fn remove_leftovers(repository: &Repository) -> laravel::Result<u64> {
    let (owner, repo) = key(repository);

    RepositorySecret::query()
        .filter(
            RepositorySecret::repository_id.is_null()
                & RepositorySecret::owner.eq(owner)
                & RepositorySecret::repo.eq(repo),
        )
        .delete()
        .await
}

/// The secrets that have a row without an id under the name a repository has today. A page and
/// a Launch use it to say that a value waits for an operator, and for nothing else: the name
/// does not make the rows this repository's.
pub async fn waiting_under(repository: &Repository) -> laravel::Result<Vec<String>> {
    let rows = without_an_id(Some(repository)).await?;

    Ok(rows.into_iter().map(|row| row.name).collect())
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
        // The value and the mark of the archives that may hold it are written together.
        let written = db::transaction(async |_tx| {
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
                        repository_id: Some(repository.id()),
                        owner: owner.as_str(),
                        repo: repo.as_str(),
                        name: name.as_str(),
                        value: value,
                        set_by: by.id,
                        set_at: laravel::now(),
                    })
                    .await?;
                }
            }
            index::mark_stale(Stale::Repository(&owner, &repo)).await
        })
        .await;
        match written {
            Ok(()) => return Ok(()),
            // An operator's placing, or another admin, gave the repository this secret since the read.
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
    Secrets {
        secrets: Vec<SecretAsk>,
        left_out: Vec<LeftOut>,
    },
}

pub async fn asked(token: &Token, repository: &Repository) -> laravel::Result<Asked> {
    let Some(text) = github::file(token, repository, "kitchen-setup.toml", None).await? else {
        return Ok(Asked::NoFile);
    };

    Ok(match KitchenSetup::parse(&text) {
        Ok(read) => Asked::Secrets {
            secrets: read.setup.secrets,
            left_out: read.left_out,
        },
        Err(invalid) => Asked::Invalid(invalid),
    })
}

/// What a Launch found for the secrets its `kitchen-setup.toml` asks for: the values the Box
/// gets, the ones it does not get, and the names that have no value.
pub struct ForLaunch {
    pub values: Vec<Found>,
    /// Found and kept back, because the launcher cannot write to the repository. The values stay
    /// in the Kitchen's process, for the job log to hide.
    pub withheld: Vec<Found>,
    pub missing: Vec<Missing>,
}

/// A value for an asked name, and where it came from.
pub struct Found {
    pub name: SecretName,
    pub value: String,
    pub from: GivenFrom,
}

/// An asked name without a value.
pub struct Missing {
    pub ask: SecretAsk,
    /// Why 1Password gives it none, when the Kitchen reads 1Password.
    pub lacks: Option<Lacks>,
}

impl ForLaunch {
    pub fn missing_required(&self) -> impl Iterator<Item = &Missing> {
        self.missing.iter().filter(|missing| missing.ask.required)
    }
}

/// What a Launch hands over, for the repository and the access its Box's token is for
/// (`box_github::for_launch`). Both come from the one answer GitHub gave that Launch, so the
/// values are never another repository's than the token's (#341). The values are for people who
/// can write to the repository (#296): a Launch takes read access only, and a Box's launcher has
/// a shell on it.
///
/// A stored value wins. A name without one gets the field of the repository's item in the
/// Kitchen's 1Password vault, when the Kitchen reads one (ADR-0002). The vault is read at most
/// once, only when a name has no stored value, and for a reader too: a name that 1Password holds
/// is then withheld, not missing.
pub async fn for_launch(
    repository: &ResolvedRepository,
    access: BoxAccess,
    asks: &[SecretAsk],
) -> laravel::Result<ForLaunch> {
    let mut found = ForLaunch {
        values: Vec::new(),
        withheld: Vec::new(),
        missing: Vec::new(),
    };
    if asks.is_empty() {
        return Ok(found);
    }

    let stored = stored(repository).await?;
    let stored_value = |ask: &SecretAsk| {
        stored
            .iter()
            .find(|secret| secret.name == ask.name.as_str())
            .map(|secret| secret.value.as_str().to_owned())
    };
    let item = match one_password::vault() {
        Some(vault) if asks.iter().any(|ask| stored_value(ask).is_none()) => {
            Some(vault.item(repository, one_password::AT_LAUNCH).await)
        }
        _ => None,
    };

    let handed = access == BoxAccess::Write;
    for ask in asks {
        let value = match (stored_value(ask), &item) {
            (Some(value), _) => Ok((value, GivenFrom::Stored)),
            (None, Some(item)) => item
                .value(ask.name.as_str())
                .map(|value| (value.to_owned(), GivenFrom::OnePassword))
                .map_err(Some),
            (None, None) => Err(None),
        };
        match value {
            Ok((value, from)) => {
                let value = Found {
                    name: ask.name.clone(),
                    value,
                    from,
                };
                if handed {
                    found.values.push(value);
                } else {
                    found.withheld.push(value);
                }
            }
            Err(lacks) => found.missing.push(Missing {
                ask: ask.clone(),
                lacks,
            }),
        }
    }

    Ok(found)
}

/// Where a repository admin sets the repository's secrets.
pub fn page_url(repository: &Repository) -> String {
    format!(
        "{}/{repository}/secrets",
        laravel::config().app.url.trim_end_matches('/')
    )
}
