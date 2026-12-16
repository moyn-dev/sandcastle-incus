use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::time::Timestamp;

/// A person's GitHub grant (#409): the user token of their newest sign-in with its refresh
/// token, both encrypted with `APP_KEY`. Only `actions::github_grant` reads or writes it. Its
/// `Debug` shows neither token.
#[model(table = "github_grants")]
pub struct GitHubGrant {
    pub id: u64,
    pub user_id: u64,
    #[serde(skip)]
    pub access_token: Encrypted<String>,
    #[serde(skip)]
    pub refresh_token: Encrypted<String>,
    pub expires_at: Timestamp,
    pub refresh_expires_at: Option<Timestamp>,
    /// One more at every write, so a refresh writes only over the row it read.
    pub generation: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}
