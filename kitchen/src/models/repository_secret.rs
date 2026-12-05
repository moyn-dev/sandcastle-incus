use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::time::Timestamp;

/// A value a repository's Boxes get at Launch, kept encrypted with `APP_KEY`. `owner` and `repo`
/// are lower case, as GitHub compares them.
#[model(table = "repository_secrets")]
pub struct RepositorySecret {
    pub id: u64,
    pub owner: String,
    pub repo: String,
    pub name: String,
    #[serde(skip)]
    pub value: Encrypted<String>,
    /// Who set the value last.
    pub set_by: u64,
    pub set_at: Timestamp,
}
