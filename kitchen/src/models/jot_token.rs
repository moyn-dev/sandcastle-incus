use laravel::crypt::Encrypted;
use laravel::model::model;

#[model(table = "jot_tokens")]
pub struct JotToken {
    pub id: u64,
    pub user_id: u64,
    #[serde(skip)]
    pub value: Encrypted<String>,
}
