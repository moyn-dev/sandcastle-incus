//! A repository's default branch read as Git objects by their IDs (#472): one commit is pinned
//! first, and every tree and blob after it is asked for by the ID its parent names. The ID is the
//! SHA-1 of the object, so each answer is checked against it: a moved branch, a replaced object or
//! a truncated tree cannot change what is read.

use std::fmt;

use laravel::auth::social::Token;
use laravel::http::client::Response;
use ring::digest::{SHA1_FOR_LEGACY_USE_ONLY, digest};
use serde::Deserialize;

use super::{
    GitHubTokenNeeded, RateLimited, Repository, ResolvedRepository, ServerError, Source, get, hidden, path_encoded,
};

/// A Git object's ID: 40 lower-case hex digits.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId(String);

impl ObjectId {
    pub fn parse(text: &str) -> Option<Self> {
        (text.len() == 40 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn of(kind: &str, content: &[u8]) -> Self {
        let mut object = format!("{kind} {}\0", content.len()).into_bytes();
        object.extend_from_slice(content);

        Self(hex(digest(&SHA1_FOR_LEGACY_USE_ONLY, &object).as_ref()))
    }

    fn raw(&self) -> Vec<u8> {
        (0..20)
            .map(|at| u8::from_str_radix(&self.0[at * 2..at * 2 + 2], 16).expect("hex digits"))
            .collect()
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The mode of a tracked file that may go into a build context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitMode {
    Regular,
    Executable,
}

impl GitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "100644",
            Self::Executable => "100755",
        }
    }
}

/// What a tree entry is, by its mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
    File {
        mode: GitMode,
        size: u64,
    },
    Tree,
    Symlink,
    /// A submodule's commit.
    Gitlink,
    /// A mode Git does not write today, such as `100664`.
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub name: String,
    pub kind: EntryKind,
    pub id: ObjectId,
}

/// One level of a tree, checked against its ID.
#[derive(Debug, Clone)]
pub struct Tree {
    pub id: ObjectId,
    pub entries: Vec<TreeEntry>,
}

impl Tree {
    pub fn entry(&self, name: &str) -> Option<&TreeEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }
}

/// GitHub's answer about the repository's Git objects cannot be trusted: an object is missing, does
/// not hash to its ID, or a tree came back truncated. Never an absence.
#[derive(Debug, thiserror::Error)]
#[error("GitHub's Git data for {repository} cannot be read: {why}")]
pub struct GitDataUnreadable {
    pub repository: Repository,
    pub why: String,
}

/// Where the default branch's objects are read from.
pub enum DefaultTree<'a> {
    Pinned(Pinned<'a>),
    /// Simulated GitHub keeps no Git objects, only the person's `kitchen-setup.toml`.
    Simulated {
        kitchen_setup: Option<String>,
    },
}

/// One commit of the default branch, resolved once. Every read after it names an object by ID.
pub struct Pinned<'a> {
    api: String,
    token: &'a Token,
    repository: Repository,
    pub repository_id: u64,
    /// `refs/heads/<default branch>` as it pointed when it was resolved.
    pub default_ref: String,
    pub commit: ObjectId,
    pub root: ObjectId,
}

/// The repository GitHub calls `repository.id()` now, its default branch's commit and root tree.
/// An error when the person cannot read the repository, when the name leads to another repository,
/// or when GitHub does not answer.
pub async fn default_tree<'a>(token: &'a Token, repository: &ResolvedRepository) -> laravel::Result<DefaultTree<'a>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => {
            return Ok(DefaultTree::Simulated {
                kitchen_setup: person.file(repository.repository(), "kitchen-setup.toml"),
            });
        }
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct Repo {
        id: u64,
        full_name: String,
        default_branch: String,
    }
    #[derive(Deserialize)]
    struct Ref {
        object: RefObject,
    }
    #[derive(Deserialize)]
    struct RefObject {
        sha: String,
        #[serde(rename = "type")]
        kind: String,
    }
    #[derive(Deserialize)]
    struct Commit {
        sha: String,
        tree: CommitTree,
    }
    #[derive(Deserialize)]
    struct CommitTree {
        sha: String,
    }

    let unreadable = |why: String| GitDataUnreadable {
        repository: repository.repository().clone(),
        why,
    };
    let response = get(&api, token, &format!("/repos/{}", repository.repository())).await?;
    if hidden(&response)? {
        return Err(unreadable("the person cannot read the repository".to_owned()).into());
    }
    let repo: Repo = response.json()?;
    if repo.id != repository.id() {
        return Err(unreadable(format!(
            "the name leads to repository {}, not {}",
            repo.id,
            repository.id()
        ))
        .into());
    }
    let name: Repository = repo.full_name.parse()?;

    let path = format!("/repos/{name}/git/ref/heads/{}", path_encoded(&repo.default_branch));
    let answer: Ref = object_answer(&name, get(&api, token, &path).await?, "the default branch")?.json()?;
    let commit = match ObjectId::parse(&answer.object.sha) {
        Some(commit) if answer.object.kind == "commit" => commit,
        _ => return Err(unreadable("the default branch does not name a commit".to_owned()).into()),
    };

    let path = format!("/repos/{name}/git/commits/{commit}");
    let answer: Commit = object_answer(&name, get(&api, token, &path).await?, "the commit")?.json()?;
    let root = ObjectId::parse(&answer.tree.sha)
        .filter(|_| answer.sha == commit.as_str())
        .ok_or_else(|| unreadable(format!("GitHub's answer for commit {commit} is another commit")))?;

    Ok(DefaultTree::Pinned(Pinned {
        api,
        token,
        repository: name,
        repository_id: repo.id,
        default_ref: format!("refs/heads/{}", repo.default_branch),
        commit,
        root,
    }))
}

impl Pinned<'_> {
    pub fn repository(&self) -> &Repository {
        &self.repository
    }

    /// One level of the tree `id`, whole and hashing to `id`.
    pub async fn tree(&self, id: &ObjectId) -> laravel::Result<Tree> {
        tree(&self.api, self.token, &self.repository, id).await
    }

    /// The blob `id`'s bytes, hashing to `id`. `size` is what its tree entry says.
    pub async fn blob(&self, id: &ObjectId, size: u64) -> laravel::Result<Vec<u8>> {
        blob(&self.api, self.token, &self.repository, id, size).await
    }
}

/// The blob `id` of `repository`, with a person's token, outside a pinned read: by ID, so it is
/// the bytes the pinned tree named whatever the branch does now.
pub async fn blob_by_id(token: &Token, repository: &Repository, id: &ObjectId, size: u64) -> laravel::Result<Vec<u8>> {
    let api = match Source::of(token).await? {
        Source::Simulated(_) => {
            return Err(laravel::Error::msg("simulated GitHub keeps no Git objects"));
        }
        Source::Live(api) => api,
    };

    blob(&api, token, repository, id, size).await
}

async fn tree(api: &str, token: &Token, repository: &Repository, id: &ObjectId) -> laravel::Result<Tree> {
    #[derive(Deserialize)]
    struct Answer {
        tree: Vec<Entry>,
        #[serde(default)]
        truncated: bool,
    }
    #[derive(Deserialize)]
    struct Entry {
        path: String,
        mode: String,
        #[serde(rename = "type")]
        kind: String,
        sha: String,
        size: Option<u64>,
    }

    let unreadable = |why: String| GitDataUnreadable {
        repository: repository.clone(),
        why,
    };
    let path = format!("/repos/{repository}/git/trees/{id}");
    let answer: Answer = object_answer(repository, get(api, token, &path).await?, "a tree")?.json()?;
    if answer.truncated {
        return Err(unreadable(format!("tree {id} came back truncated")).into());
    }

    let mut object = Vec::new();
    let mut entries = Vec::with_capacity(answer.tree.len());
    for entry in answer.tree {
        let object_id = ObjectId::parse(&entry.sha)
            .ok_or_else(|| unreadable(format!("tree {id} names an object {:?}", entry.sha)))?;
        let kind = match (entry.mode.as_str(), entry.kind.as_str(), entry.size) {
            ("100644", "blob", Some(size)) => EntryKind::File {
                mode: GitMode::Regular,
                size,
            },
            ("100755", "blob", Some(size)) => EntryKind::File {
                mode: GitMode::Executable,
                size,
            },
            ("040000" | "40000", "tree", _) => EntryKind::Tree,
            ("120000", "blob", _) => EntryKind::Symlink,
            ("160000", "commit", _) => EntryKind::Gitlink,
            (mode, _, _) => EntryKind::Other(mode.to_owned()),
        };
        // Git writes a tree's mode as `40000`; GitHub answers `040000`...
        object.extend_from_slice(entry.mode.trim_start_matches('0').as_bytes());
        object.push(b' ');
        object.extend_from_slice(entry.path.as_bytes());
        object.push(0);
        object.extend_from_slice(&object_id.raw());
        entries.push(TreeEntry {
            name: entry.path,
            kind,
            id: object_id,
        });
    }
    if ObjectId::of("tree", &object) != *id {
        return Err(unreadable(format!("GitHub's answer for tree {id} does not hash to it")).into());
    }

    Ok(Tree {
        id: id.clone(),
        entries,
    })
}

async fn blob(api: &str, token: &Token, repository: &Repository, id: &ObjectId, size: u64) -> laravel::Result<Vec<u8>> {
    let path = format!("/repos/{repository}/git/blobs/{id}");
    let response = get(api, token, &path).accept("application/vnd.github.raw+json").await?;
    let bytes = object_answer(repository, response, "a blob")?.bytes().to_vec();
    if bytes.len() as u64 != size || ObjectId::of("blob", &bytes) != *id {
        return Err(GitDataUnreadable {
            repository: repository.clone(),
            why: format!("GitHub's answer for blob {id} does not hash to it"),
        }
        .into());
    }

    Ok(bytes)
}

/// An answer about an object the pinned commit names. Unlike [`hidden`], a `404` is no absence:
/// the object must be there, so it is an error.
fn object_answer(repository: &Repository, response: Response, what: &str) -> laravel::Result<Response> {
    if let Some(limited) = RateLimited::of(&response) {
        return Err(limited.into());
    }
    match response.status().as_u16() {
        200..=299 => Ok(response),
        401 => Err(GitHubTokenNeeded.into()),
        status @ 500..=599 => Err(ServerError(status).into()),
        status => Err(GitDataUnreadable {
            repository: repository.clone(),
            why: format!("GitHub answered HTTP {status} for {what}"),
        }
        .into()),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_object_id_is_the_sha1_git_gives() {
        // `printf 'hello\n' | git hash-object --stdin`
        assert_eq!(
            ObjectId::of("blob", b"hello\n").as_str(),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
        // `git hash-object -t tree /dev/null`
        assert_eq!(
            ObjectId::of("tree", b"").as_str(),
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
        );
    }

    #[test]
    fn only_forty_lower_case_hex_digits_are_an_id() {
        assert!(ObjectId::parse("ce013625030ba8dba906f756967f9e9ca394464a").is_some());
        for wrong in [
            "CE013625030BA8DBA906F756967F9E9CA394464A",
            "ce01362503",
            "../../../../etc/passwd/aaaaaaaaaaaaaaaaaaaaaa",
            "ce013625030ba8dba906f756967f9e9ca394464a0",
        ] {
            assert!(ObjectId::parse(wrong).is_none(), "{wrong}");
        }
    }
}
