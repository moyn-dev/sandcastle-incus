//! What must not leave the Kitchen in a summary, whatever the transcript held: tokens in their
//! known shapes, and private addresses. kitchen-setup's `summary.redact`, as it was.

use std::sync::LazyLock;

use regex::Regex;

static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,}|ops_[A-Za-z0-9_-]{20,}|xox[abpr]-[A-Za-z0-9-]{10,})|(?i:bearer\s+)[A-Za-z0-9._~+/=-]{16,}",
    )
    .expect("the secret pattern compiles")
});

static PRIVATE_IP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:10(?:\.\d{1,3}){3}|192\.168(?:\.\d{1,3}){2}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2}|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])(?:\.\d{1,3}){2})\b",
    )
    .expect("the address pattern compiles")
});

/// `text` with every token shape replaced by `[secret]` and every private address by
/// `[private address]`.
pub fn redact(text: &str) -> String {
    PRIVATE_IP
        .replace_all(&SECRET.replace_all(text, "[secret]"), "[private address]")
        .into_owned()
}
