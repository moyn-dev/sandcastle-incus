use laravel::crypt::Encrypted;
use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// A value a Box was given at a Launch: a repository secret's value or the model proxy's key,
/// kept encrypted with `APP_KEY` so the Box's summary can remove it, also after the value was
/// replaced or removed. It is kept by the Box's name while the Box lives, and by its archive
/// from the delete: until the summary is written or given up when it came from the Kitchen, and
/// until the archive expires for 1Password and personal jot tokens.
#[model(table = "given_secrets")]
pub struct GivenSecret {
    pub id: u64,
    pub machine: String,
    /// Set when the Box is deleted. A new Box of the same name does not inherit the row then.
    pub archive_id: Option<u64>,
    #[serde(skip)]
    pub value: Encrypted<String>,
    pub source: GivenFrom,
    pub created_at: Timestamp,
}

/// Where a given value came from, which decides how long the Kitchen keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
pub enum GivenFrom {
    /// A Repository secret stored in the Kitchen, or a setting of the Kitchen's own. An archive
    /// page still hides it while it is stored.
    #[serde(rename = "stored")]
    Stored,
    /// The Kitchen's 1Password vault. Nothing else in the Kitchen knows the value, so an archive
    /// page hides it only with this row.
    #[serde(rename = "1password")]
    OnePassword,
    /// Keep old tokens for redaction even after the launcher removes or replaces them.
    #[serde(rename = "jot")]
    Jot,
}
