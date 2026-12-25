use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::time::Timestamp;

/// X's app-only key, as a Kitchen admin saved it on `/admin/x-key` (#613, ADR-0009). There is at
/// most one row. The key is encrypted with `APP_KEY` and never leaves the Kitchen but to X's API.
#[model(table = "x_api_keys")]
pub struct XApiKey {
    pub id: u64,
    /// Always 1, unique, so a save is an upsert.
    pub singleton: i64,
    #[serde(skip)]
    pub bearer_token: Encrypted<String>,
    /// The Kitchen admin who saved it.
    pub set_by_login: String,
    pub set_at: Timestamp,
    /// When X accepted it, at that save; not updated later.
    pub checked_at: Timestamp,
}
