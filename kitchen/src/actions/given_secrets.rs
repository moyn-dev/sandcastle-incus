//! What each Box was given: the values a Launch handed over, kept until the Box's summary is
//! done, so the summary, and until then the sessions and archive pages, remove a value that was
//! replaced or removed after the Launch. Rotating a secret after a leak is exactly when the old
//! value is in the transcripts.
//!
//! No value from here goes into a prop, a log line or a failure text.

use laravel::model::{create, update};
use laravel::time::Timestamp;

use crate::models::GivenSecret;

/// Keeps the values a Launch is about to hand to the Box that exists since `since`. A relaunch
/// adds to what is kept and never replaces it: the transcripts hold the older values too.
pub async fn remember(machine: &str, since: Timestamp, values: &[String]) -> laravel::Result<()> {
    // Rows that cannot be read are no reason to refuse a Launch; the value is kept once more.
    let known = of_box(machine, since).await.unwrap_or_default();
    let mut added: Vec<&String> = Vec::new();
    for value in values {
        if value.is_empty() || known.contains(value) || added.contains(&value) {
            continue;
        }
        create!(GivenSecret {
            machine: machine,
            value: value.as_str(),
            created_at: laravel::now(),
        })
        .await?;
        added.push(value);
    }

    Ok(())
}

/// What the Box that exists since `since` was given. A row under its name from before that is
/// an earlier Box's, left behind, and not this one's. A value that cannot be decrypted is an
/// error.
pub async fn of_box(machine: &str, since: Timestamp) -> laravel::Result<Vec<String>> {
    Ok(GivenSecret::query()
        .filter(
            GivenSecret::machine.eq(machine) & GivenSecret::archive_id.is_null() & GivenSecret::created_at.ge(since),
        )
        .get()
        .await?
        .into_iter()
        .map(|row| row.value.into_inner())
        .collect())
}

/// The Box that existed since `since` is deleted and `archive_id` holds its sessions: what it
/// was given is the archive's from now on, so a new Box of the same name starts with nothing.
/// What an earlier Box of the name left behind goes away: no archive is waiting for it.
pub async fn keep_for(machine: &str, since: Timestamp, archive_id: u64) -> laravel::Result<()> {
    GivenSecret::query()
        .filter(
            GivenSecret::machine.eq(machine) & GivenSecret::archive_id.is_null() & GivenSecret::created_at.lt(since),
        )
        .delete()
        .await?;
    update!(GivenSecret::query().filter(GivenSecret::machine.eq(machine) & GivenSecret::archive_id.is_null()) {
        archive_id: Some(archive_id),
    })
    .await?;

    Ok(())
}

/// What the Box of this archive was given. A value that cannot be decrypted is an error.
pub async fn of_archive(archive_id: u64) -> laravel::Result<Vec<String>> {
    Ok(GivenSecret::query()
        .filter(GivenSecret::archive_id.eq(archive_id))
        .get()
        .await?
        .into_iter()
        .map(|row| row.value.into_inner())
        .collect())
}

/// The archive's summary is written or given up, none is made, or the archive expired.
pub async fn forget_archive(archive_id: u64) -> laravel::Result<()> {
    GivenSecret::query()
        .filter(GivenSecret::archive_id.eq(archive_id))
        .delete()
        .await?;

    Ok(())
}

/// The Box is gone and left no archive, so nothing of it is summarized.
pub async fn forget_box(machine: &str) -> laravel::Result<()> {
    GivenSecret::query()
        .filter(GivenSecret::machine.eq(machine) & GivenSecret::archive_id.is_null())
        .delete()
        .await?;

    Ok(())
}
