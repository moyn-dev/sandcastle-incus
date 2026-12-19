//! Which image a fresh Box would boot, read from one pinned commit of the repository's default
//! branch (#472, plan PR 05). A pull request's branch never takes part: its `[image]`, recipe and
//! build files cannot seed or change the selection. Nothing in a Launch calls this yet (plan PR 14).

use std::collections::HashMap;

use laravel::auth::social::Token;

use super::{ContextPath, ImageConfig, InvalidKitchenSetup, RepoPath};
use crate::actions::github::image_tree::{self, DefaultTree, EntryKind, GitMode, ObjectId, Pinned, Tree, TreeEntry};
use crate::actions::github::{Repository, ResolvedRepository};

/// What the default branch's commit says about a fresh Box's image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageAt {
    /// Proven absence: the stock image and the Repository image of #395 stay in force.
    Legacy(Legacy),
    Snapshot(Box<Snapshot>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Legacy {
    /// The commit's root tree has no `kitchen-setup.toml`.
    NoSetupFile,
    /// Its `kitchen-setup.toml` has no `[image]`.
    NoImage,
}

/// The recipe and the names a build context may hold, all from `commit`. Only the recipe and the
/// ignore rules have been read; a file's bytes are read by [`Snapshot::bodies`], by blob ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub repository_id: u64,
    pub repository: Repository,
    pub default_ref: String,
    pub commit: ObjectId,
    pub dockerfile_path: RepoPath,
    pub recipe_bytes: Vec<u8>,
    /// The Dockerfile first, then `[image] files` in the file's order, each from the
    /// Dockerfile's directory.
    pub entries: Vec<ContextEntry>,
    pub ignore_rules: Option<IgnoreRules>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextEntry {
    pub path: ContextPath,
    pub mode: GitMode,
    pub blob: ObjectId,
    pub size: u64,
}

/// The Docker ignore file that applies, as control data: it only narrows the entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoreRules {
    pub path: RepoPath,
    pub bytes: Vec<u8>,
}

/// A file of the context with its bytes, as [`Snapshot::bodies`] read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFile {
    pub entry: ContextEntry,
    pub bytes: Vec<u8>,
}

pub const MAX_SETUP_BYTES: u64 = 1024 * 1024;
pub const MAX_RECIPE_BYTES: u64 = 1024 * 1024;
pub const MAX_IGNORE_BYTES: u64 = 1024 * 1024;
/// The Dockerfile and its selected files together.
pub const MAX_CONTEXT_FILES: usize = 256;
pub const MAX_CONTEXT_BYTES: u64 = 64 * 1024 * 1024;

/// The default branch's commit asks for an image that cannot be built as it stands. Nothing is
/// scheduled; the sentence says what to change on the default branch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotRefused {
    #[error("kitchen-setup.toml on the default branch: {0}")]
    Setup(String),
    #[error("{path} on the default branch is a {what}, not a tracked regular file")]
    NotAFile { path: String, what: &'static str },
    #[error("{path} on the default branch goes through {through}, which is a {what}, not a directory")]
    NotADirectory {
        path: String,
        through: String,
        what: &'static str,
    },
    #[error("{path} is not on the default branch")]
    Missing { path: String },
    #[error("{path} is {size} bytes; at most {limit} are allowed")]
    TooLarge { path: String, size: u64, limit: u64 },
    #[error("[image] selects {count} files with the Dockerfile; at most {MAX_CONTEXT_FILES} are allowed")]
    TooManyFiles { count: usize },
    #[error("the build files are more than {MAX_CONTEXT_BYTES} bytes together")]
    ContextTooLarge,
    #[error("{0} is not one of the snapshot's build files")]
    NotSelected(String),
}

/// Reads the image the default branch's current commit selects, asking GitHub with the person's
/// token about `repository`, which must still be the repository of that ID.
pub async fn image_at(token: &Token, repository: &ResolvedRepository) -> laravel::Result<ImageAt> {
    let pinned = match image_tree::default_tree(token, repository).await? {
        DefaultTree::Pinned(pinned) => pinned,
        DefaultTree::Simulated { kitchen_setup } => return simulated(kitchen_setup.as_deref()),
    };
    let mut trees = Trees {
        pinned: &pinned,
        read: HashMap::new(),
    };
    let root = trees.read(&pinned.root.clone()).await?;

    let setup = match root.entry("kitchen-setup.toml") {
        None => return Ok(ImageAt::Legacy(Legacy::NoSetupFile)),
        Some(entry) => {
            let (_, id, size) = regular(entry, "kitchen-setup.toml")?;
            limited("kitchen-setup.toml", size, MAX_SETUP_BYTES)?;
            pinned.blob(&id, size).await?
        }
    };
    let Some(image) = image_config(&setup)? else {
        return Ok(ImageAt::Legacy(Legacy::NoImage));
    };
    let count = image.files.len() + 1;
    if count > MAX_CONTEXT_FILES {
        return Err(SnapshotRefused::TooManyFiles { count }.into());
    }

    let mut entries = Vec::with_capacity(count);
    let mut total: u64 = 0;
    for path in std::iter::once(image.recipe()).chain(image.files.iter().cloned()) {
        let at = image.repository_path(&path);
        let (mode, blob, size) = match trees.find(at.as_str()).await? {
            Some(entry) => regular(&entry, at.as_str())?,
            None => {
                return Err(SnapshotRefused::Missing {
                    path: at.as_str().to_owned(),
                }
                .into());
            }
        };
        total = total.checked_add(size).ok_or(SnapshotRefused::ContextTooLarge)?;
        if total > MAX_CONTEXT_BYTES {
            return Err(SnapshotRefused::ContextTooLarge.into());
        }
        entries.push(ContextEntry { path, mode, blob, size });
    }
    let recipe = &entries[0];
    limited(image.dockerfile.as_str(), recipe.size, MAX_RECIPE_BYTES)?;

    let mut ignore = None;
    for path in image.ignore_files() {
        let at = image.repository_path(&path);
        if let Some(entry) = trees.find(at.as_str()).await? {
            let (_, id, size) = regular(&entry, at.as_str())?;
            limited(at.as_str(), size, MAX_IGNORE_BYTES)?;
            ignore = Some((at, id, size));
            break;
        }
    }

    let recipe_bytes = pinned.blob(&recipe.blob, recipe.size).await?;
    let ignore_rules = match ignore {
        Some((path, id, size)) => Some(IgnoreRules {
            path,
            bytes: pinned.blob(&id, size).await?,
        }),
        None => None,
    };

    Ok(ImageAt::Snapshot(Box::new(Snapshot {
        repository_id: pinned.repository_id,
        repository: pinned.repository().clone(),
        default_ref: pinned.default_ref.clone(),
        commit: pinned.commit.clone(),
        dockerfile_path: image.dockerfile,
        recipe_bytes,
        entries,
        ignore_rules,
    })))
}

impl Snapshot {
    /// The bytes of the entries named in `surviving`, which must all be entries of this snapshot,
    /// in the snapshot's order. Each is read by its blob ID, so the default branch may have moved.
    /// Nothing is asked of GitHub when a name is not an entry.
    pub async fn bodies(&self, token: &Token, surviving: &[ContextPath]) -> laravel::Result<Vec<ContextFile>> {
        if let Some(stray) = surviving
            .iter()
            .find(|path| !self.entries.iter().any(|entry| entry.path == **path))
        {
            return Err(SnapshotRefused::NotSelected(stray.as_str().to_owned()).into());
        }

        let mut files = Vec::new();
        for entry in self.entries.iter().filter(|entry| surviving.contains(&entry.path)) {
            let bytes = if entry.blob == self.entries[0].blob {
                self.recipe_bytes.clone()
            } else {
                image_tree::blob_by_id(token, &self.repository, &entry.blob, entry.size).await?
            };
            files.push(ContextFile {
                entry: entry.clone(),
                bytes,
            });
        }

        Ok(files)
    }
}

/// Simulated GitHub has a `kitchen-setup.toml` and no Git objects, so it can prove absence only.
fn simulated(kitchen_setup: Option<&str>) -> laravel::Result<ImageAt> {
    let Some(text) = kitchen_setup else {
        return Ok(ImageAt::Legacy(Legacy::NoSetupFile));
    };
    match image_config(text.as_bytes())? {
        None => Ok(ImageAt::Legacy(Legacy::NoImage)),
        Some(_) => Err(laravel::Error::msg(
            "simulated GitHub keeps no Git objects, so it cannot snapshot an [image]",
        )),
    }
}

fn image_config(setup: &[u8]) -> laravel::Result<Option<ImageConfig>> {
    let text = std::str::from_utf8(setup).map_err(|_| SnapshotRefused::Setup("the file is not UTF-8".to_owned()))?;
    let read = ImageConfig::parse_default(text)
        .map_err(|invalid: InvalidKitchenSetup| SnapshotRefused::Setup(invalid.reason().to_owned()))?;

    Ok(read.image)
}

fn regular(entry: &TreeEntry, path: &str) -> Result<(GitMode, ObjectId, u64), SnapshotRefused> {
    match &entry.kind {
        EntryKind::File { mode, size } => Ok((*mode, entry.id.clone(), *size)),
        other => Err(SnapshotRefused::NotAFile {
            path: path.to_owned(),
            what: what(other),
        }),
    }
}

fn limited(path: &str, size: u64, limit: u64) -> Result<(), SnapshotRefused> {
    if size > limit {
        return Err(SnapshotRefused::TooLarge {
            path: path.to_owned(),
            size,
            limit,
        });
    }

    Ok(())
}

fn what(kind: &EntryKind) -> &'static str {
    match kind {
        EntryKind::File { .. } => "file",
        EntryKind::Tree => "directory",
        EntryKind::Symlink => "symbolic link",
        EntryKind::Gitlink => "submodule",
        EntryKind::Other(_) => "file of an unknown mode",
    }
}

/// The trees of the pinned commit, each read once by its ID.
struct Trees<'a> {
    pinned: &'a Pinned<'a>,
    read: HashMap<ObjectId, Tree>,
}

impl Trees<'_> {
    async fn read(&mut self, id: &ObjectId) -> laravel::Result<Tree> {
        if let Some(tree) = self.read.get(id) {
            return Ok(tree.clone());
        }
        let tree = self.pinned.tree(id).await?;
        self.read.insert(id.clone(), tree.clone());

        Ok(tree)
    }

    /// The entry at `path` from the root, through directories only: a symbolic link, submodule
    /// or file on the way is a refusal, never followed. `None` when the last name is not there.
    async fn find(&mut self, path: &str) -> laravel::Result<Option<TreeEntry>> {
        let (directories, name) = path
            .rsplit_once('/')
            .map_or(("", path), |(directories, name)| (directories, name));
        let mut tree = self.read(&self.pinned.root.clone()).await?;
        let mut through = String::new();
        for directory in directories.split('/').filter(|part| !part.is_empty()) {
            through = if through.is_empty() {
                directory.to_owned()
            } else {
                format!("{through}/{directory}")
            };
            let entry = match tree.entry(directory) {
                None => {
                    return Err(SnapshotRefused::Missing { path: path.to_owned() }.into());
                }
                Some(entry) => entry.clone(),
            };
            if entry.kind != EntryKind::Tree {
                return Err(SnapshotRefused::NotADirectory {
                    path: path.to_owned(),
                    through,
                    what: what(&entry.kind),
                }
                .into());
            }
            tree = self.read(&entry.id).await?;
        }

        Ok(tree.entry(name).cloned())
    }
}
