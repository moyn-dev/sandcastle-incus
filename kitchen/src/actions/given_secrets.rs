//! What each Box was given: the values a Launch handed over, kept until the Box's summary is
//! done, so the summary, and until then the sessions and archive pages, remove a value that was
//! replaced or removed after the Launch. Rotating a secret after a leak is exactly when the old
//! value is in the transcripts. The Kitchen keeps 1Password values and personal jot tokens
//! until the archive expires so its pages can still hide them after rotation.
//!
//! No value from here goes into a prop, a log line or a failure text.

use laravel::db;
use laravel::model::{create, update};
use laravel::time::Timestamp;

use crate::actions::agent_sessions::index::{self, Stale};
use crate::models::{Archive, GivenFrom, GivenSecret};

/// Keeps the values a Launch is about to hand to the Box that exists since `since`, with where
/// they came from. A relaunch adds to what is kept and never replaces it: the transcripts hold
/// the older values too. Rows that cannot be read are an error, as everywhere: the Launch has
/// stopped on them before this.
pub async fn remember(machine: &str, since: Timestamp, source: GivenFrom, values: &[String]) -> laravel::Result<()> {
    // A value kept as stored goes with the summary, so the same value from 1Password needs a row
    // of its own.
    let known: Vec<String> = of_box_rows(machine, since)
        .await?
        .into_iter()
        .filter(|row| row.source == source)
        .map(|row| row.value.into_inner())
        .collect();
    // The values and the mark of the Box's capture are written together.
    db::transaction(async |_tx| {
        let mut added: Vec<&String> = Vec::new();
        for value in values {
            if value.is_empty() || known.contains(value) || added.contains(&value) {
                continue;
            }
            create!(GivenSecret {
                machine: machine,
                value: value.as_str(),
                source: source,
                created_at: laravel::now(),
            })
            .await?;
            added.push(value);
        }
        if !added.is_empty() {
            index::mark_stale(Stale::Box(machine)).await?;
        }

        Ok(())
    })
    .await
}

/// What the Box that exists since `since` was given. A row under its name from before that is
/// an earlier Box's, left behind, and not this one's. A value that cannot be decrypted is an
/// error.
pub async fn of_box(machine: &str, since: Timestamp) -> laravel::Result<Vec<String>> {
    Ok(of_box_rows(machine, since)
        .await?
        .into_iter()
        .map(|row| row.value.into_inner())
        .collect())
}

async fn of_box_rows(machine: &str, since: Timestamp) -> laravel::Result<Vec<GivenSecret>> {
    GivenSecret::query()
        .filter(
            GivenSecret::machine.eq(machine) & GivenSecret::archive_id.is_null() & GivenSecret::created_at.ge(since),
        )
        .get()
        .await
}

/// The Box that existed since `since` is deleted and `archive_id` holds its sessions: what it
/// was given is the archive's from now on, so a new Box of the same name starts with nothing.
/// What an earlier Box of the name left behind goes away: no archive is waiting for it.
pub async fn keep_for(machine: &str, since: Timestamp, archive_id: u64) -> laravel::Result<()> {
    // The move and the mark of the archive are written together.
    db::transaction(async |_tx| {
        GivenSecret::query()
            .filter(
                GivenSecret::machine.eq(machine)
                    & GivenSecret::archive_id.is_null()
                    & GivenSecret::created_at.lt(since),
            )
            .delete()
            .await?;
        update!(GivenSecret::query().filter(GivenSecret::machine.eq(machine) & GivenSecret::archive_id.is_null()) {
            archive_id: Some(archive_id),
        })
        .await?;
        index::mark_stale(Stale::Archive(archive_id)).await
    })
    .await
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

/// What the Box with this id was given, whichever of its archives and captures holds it: the
/// values go to the Box's capture when it ends, and a capture set aside before needs them too.
/// A value that cannot be decrypted is an error.
pub async fn of_box_archives(box_id: u64) -> laravel::Result<Vec<String>> {
    let archives: Vec<u64> = Archive::query()
        .filter(Archive::box_id.eq(box_id))
        .get()
        .await?
        .into_iter()
        .map(|archive| archive.id)
        .collect();

    Ok(GivenSecret::query()
        .filter(GivenSecret::archive_id.is_in(archives))
        .get()
        .await?
        .into_iter()
        .map(|row| row.value.into_inner())
        .collect())
}

/// The archive's summary is written or given up, or none is made. The archive still needs
/// 1Password values and personal jot tokens to redact its pages.
pub async fn forget_stored(archive_id: u64) -> laravel::Result<()> {
    GivenSecret::query()
        .filter(GivenSecret::archive_id.eq(archive_id) & GivenSecret::source.eq(GivenFrom::Stored))
        .delete()
        .await?;

    Ok(())
}

/// The archive expired: all it was given goes.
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
