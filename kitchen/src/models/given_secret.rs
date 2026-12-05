use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::time::Timestamp;

/// A value a Box was given at a Launch: a repository secret's value or the model proxy's key,
/// kept encrypted with `APP_KEY` so the Box's summary can remove it, also after the value was
/// replaced or removed. It is kept by the Box's name while the Box lives, and by its archive
/// from the delete until the summary is written or given up.
#[model(table = "given_secrets")]
pub struct GivenSecret {
    pub id: u64,
    pub machine: String,
    /// Set when the Box is deleted. A new Box of the same name does not inherit the row then.
    pub archive_id: Option<u64>,
    #[serde(skip)]
    pub value: Encrypted<String>,
    pub created_at: Timestamp,
}
