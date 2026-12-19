#[allow(dead_code)]
pub mod activity_home;
pub mod cli;
pub mod github_app;
#[allow(dead_code)]
pub mod jot;
pub mod logs;
#[allow(dead_code)]
pub mod sessions;
#[allow(dead_code)]
pub mod stats;

/// The hash the Kitchen keeps of a Box's renewal secret: lower-case hex SHA-256.
#[allow(dead_code)]
pub fn hash(secret: &str) -> String {
    use sha2::{Digest, Sha256};

    Sha256::digest(secret)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
