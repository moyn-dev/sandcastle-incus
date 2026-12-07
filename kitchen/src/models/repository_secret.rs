use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::time::Timestamp;

/// A value a repository's Boxes get at Launch, kept encrypted with `APP_KEY`. It belongs to
/// `repository_id`, GitHub's number for the repository. `owner` and `repo` are the name GitHub
/// last answered for it, in lower case, and are there to be read, not to find the row by.
#[model(table = "repository_secrets")]
pub struct RepositorySecret {
    pub id: u64,
    /// `None` on a row from before the Kitchen stored the id, until `kitchen secrets:backfill`
    /// gives it one. No request does.
    pub repository_id: Option<u64>,
    /// On a row without an id that a repository of its name did not get, because GitHub says that
    /// repository was created after the value was set: that repository's id. The row is a leftover
    /// of an earlier repository of the name. `None` on every other row.
    pub newer_repository_id: Option<u64>,
    /// On a row without an id whose name GitHub had no repository under when the backfill asked:
    /// when it asked. The row is a leftover of a repository that is gone. `None` on every other
    /// row.
    pub orphaned_at: Option<Timestamp>,
    pub owner: String,
    pub repo: String,
    pub name: String,
    #[serde(skip)]
    pub value: Encrypted<String>,
    /// Who set the value last.
    pub set_by: u64,
    pub set_at: Timestamp,
}
