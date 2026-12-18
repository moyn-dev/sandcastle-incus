//! Which repository owners the Kitchen launches for. Every check of an owner against
//! `KITCHEN_GITHUB_ORG` is [`admits`]; `tests/owners_scan.rs` fails on one anywhere else.

use crate::config::admission::Admission;
use crate::config::github::GitHub;

/// Whether the Kitchen launches for a repository of `owner`. Under `organization` only for
/// `KITCHEN_GITHUB_ORG`, under `network` for every owner: GitHub decides each repository.
pub fn admits(owner: &str) -> bool {
    match Admission::now() {
        Admission::Network => true,
        Admission::Organization => laravel::config()
            .section::<GitHub>()
            .org
            .as_deref()
            .is_some_and(|org| org.eq_ignore_ascii_case(owner)),
    }
}

/// The owner of a short reference such as `kitchen#12`: `KITCHEN_GITHUB_ORG`, or empty, so that
/// a short reference names no repository.
pub fn default_owner() -> String {
    laravel::config().section::<GitHub>().org.clone().unwrap_or_default()
}
