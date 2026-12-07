use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::time::Timestamp;

/// A value a repository's Boxes get at Launch, kept encrypted with `APP_KEY`. It belongs to
/// `repository_id`, GitHub's number for the repository. `owner` and `repo` are the name GitHub
/// last answered for it, in lower case, and are there to be read, not to find the row by.
#[model(table = "repository_secrets")]
pub struct RepositorySecret {
    pub id: u64,
    /// `None` on a row from before the Kitchen stored the id, until an operator gives it one with
    /// `kitchen secrets:place-leftovers`. No request does, and no answer of GitHub's does.
    pub repository_id: Option<u64>,
    /// Nothing writes or reads this since #338. Before, a request noted here the id of a newer
    /// repository of the row's name. The column stays because the binary that an update replaces
    /// still serves, and reads it, until the restart.
    pub newer_repository_id: Option<u64>,
    pub owner: String,
    pub repo: String,
    pub name: String,
    #[serde(skip)]
    pub value: Encrypted<String>,
    /// Who set the value last.
    pub set_by: u64,
    pub set_at: Timestamp,
}
