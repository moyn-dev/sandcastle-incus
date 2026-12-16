use laravel::model::model;
use laravel::time::Timestamp;

#[model(table = "jot_identities")]
pub struct JotIdentity {
    pub id: u64,
    pub user_id: u64,
    pub identity_id: String,
    pub linked_at: Timestamp,
}
