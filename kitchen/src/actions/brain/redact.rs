//! What must not leave the Kitchen in a summary, whatever the transcript held: tokens in their
//! known shapes, and private addresses. The shapes are the ones no page shows either.

/// `text` with every token shape replaced by `[secret]` and every private address by
/// `[private address]`, by the table in [`crate::actions::redact`].
pub fn redact(text: &str) -> String {
    crate::actions::redact::redact(text)
}
