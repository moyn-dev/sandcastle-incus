//! Capturing a running Box's sessions (#436), so a Box that dies or is deleted outside the Kitchen
//! still leaves them behind. A capture is the Box's `Archive` row while the Box lives
//! (`deleted_at` unset, never shown on an archive page): it holds the newest whole snapshot of
//! the files the delete packs, fetched the same way (`actions::box_tar`). The delete's archive
//! replaces it in place (`archives::record`), so one lifetime of a Box is one archive.
//!
//! The scheduler captures every 15 minutes (`jobs::CaptureSessions`), a stop captures before
//! `sc stop`, and Cleanup's stop goes through the stop. A Box whose files did not change since
//! the last capture is not fetched. A capture that fails writes nothing and holds up no other.

use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::storage;
use laravel::time::Timestamp;

use crate::actions::archives;
use crate::actions::box_tar::{self, Fetched, TarFile};
use crate::actions::capture_merge;
use crate::actions::jobs;
use crate::actions::launch::BoxName;
use crate::actions::sc::{self, Machine, MachineState, ScFailed};
use crate::models::{Archive, BoxRecord};

/// How many Boxes are captured at once.
const CONCURRENT: usize = 4;

/// One Box's capture, end to end.
pub const LIMIT: Duration = Duration::from_secs(10 * 60);

/// A capture right before a stop: the stop job has ten minutes in all, and the work check and
/// `sc stop` need theirs.
pub const STOP_LIMIT: Duration = Duration::from_secs(4 * 60);

/// How long a capture's Machine must be missing from the listings before the capture is lost:
/// two scheduled runs, 15 minutes apart, less a minute for the scheduler's jitter.
const MISSING_FOR: Duration = Duration::from_secs(14 * 60);

/// How often the tar is fetched before the capture gives up on it.
const FETCH_TRIES: u32 = 2;

/// What one capture did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Captured {
    /// A new snapshot is kept.
    Kept,
    /// The Box's session files did not change since the last capture.
    Unchanged,
    /// Nothing was written, with why.
    Failed(String),
}

/// The scheduled capture: each running Box with a record and no unfinished job, a few at a time.
/// A Sandcastle that does not list its Machines captures nothing and marks nothing lost.
pub async fn capture_due() -> laravel::Result<()> {
    let machines = match sc::machines().await {
        Ok(machines) => machines,
        Err(error) if error.is::<ScFailed>() => {
            tracing::warn!(%error, "no capture: Sandcastle did not list the Boxes");
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    promote_lost(&machines).await?;

    let mut due = Vec::new();
    for record in BoxRecord::all().await? {
        let running = machines
            .iter()
            .any(|machine| machine.name == record.machine && machine.state == MachineState::Running);
        if running && jobs::unfinished(&record.machine).await?.is_none() {
            due.push(record);
        }
    }
    let results: Vec<(String, laravel::Result<Captured>)> = stream::iter(due)
        .map(|record| async move {
            let captured = within(&record, LIMIT).await;
            (record.machine, captured)
        })
        .buffer_unordered(CONCURRENT)
        .collect()
        .await;
    for (machine, captured) in results {
        match captured {
            Ok(Captured::Failed(why)) => tracing::warn!(%machine, %why, "a Box's sessions were not captured"),
            Err(error) => tracing::warn!(%machine, %error, "a Box's sessions were not captured"),
            Ok(_) => {}
        }
    }

    Ok(())
}

/// [`capture`] within `limit`. A capture that runs out of time is a failure.
pub async fn within(record: &BoxRecord, limit: Duration) -> laravel::Result<Captured> {
    match tokio::time::timeout(limit, capture(record)).await {
        Ok(captured) => captured,
        Err(_) => Ok(Captured::Failed("the capture ran out of time".to_owned())),
    }
}

/// Captures one running Box's sessions. The caller makes sure nothing else writes to the Box's
/// archive meanwhile: no unfinished job, or the job that calls.
pub async fn capture(record: &BoxRecord) -> laravel::Result<Captured> {
    let name = record.name()?;
    let current = archives::capture_of(record).await?;

    let Some(fingerprint) = fingerprint(&name).await? else {
        return Ok(Captured::Failed(
            "the Box did not say what its session files are".to_owned(),
        ));
    };
    if current
        .as_ref()
        .is_some_and(|archive| archive.fingerprint.as_deref() == Some(fingerprint.as_str()))
    {
        return Ok(Captured::Unchanged);
    }

    let (packed, _) = box_tar::pack(&name, TarFile::Capture).await?;
    let Ok(packed) = packed else {
        return Ok(Captured::Failed("the Box did not pack its sessions".to_owned()));
    };
    let partial = format!("archives/partial/{}-capture.tar.zst", record.machine);
    let kept = fetched(&name, &partial, &packed).await;
    let removed = sc::connect(&name, &format!("rm -f {}", TarFile::Capture.on_box()))?
        .timeout(2.minutes())
        .run()
        .await;
    if !matches!(&removed, Ok(result) if result.successful()) {
        tracing::info!(machine = %record.machine, "a capture's tar stays on the Box");
    }
    if !kept? {
        storage::delete(&partial).await?;
        return Ok(Captured::Failed(
            "the tar fetched from the Box is not the one it packed".to_owned(),
        ));
    }

    let mut tar = packed;
    let mut current = current;
    if let Some(previous) = &current {
        match capture_merge::grow(previous, &partial).await {
            Ok(Some(grown)) => tar = grown.tar,
            Ok(None) => {}
            Err(error) if error.is::<capture_merge::Unreadable>() => {
                set_aside(previous, &error.to_string()).await?;
                current = None;
            }
            Err(error) => {
                storage::delete(&partial).await?;
                return Ok(Captured::Failed(format!(
                    "the new snapshot could not keep what the last one had: {error}"
                )));
            }
        }
    }

    let bytes = storage::size(&partial).await?;
    let file = format!(
        "{}-{}-capture-{}.tar.zst",
        record.machine,
        record.id,
        Timestamp::from(laravel::now()).strftime("%Y%m%d-%H%M%S%.3f")
    );
    storage::move_to(&partial, &Archive::path_of(&file)).await?;
    let snapshot = Snapshot {
        file: &file,
        bytes,
        tar_sha256: &tar.sha256,
        tar_bytes: tar.bytes,
        fingerprint: &fingerprint,
    };
    if !keep(record, current.as_ref(), &snapshot).await? {
        storage::delete(&Archive::path_of(&file)).await?;
        return Ok(Captured::Failed(
            "the Box's archive changed during the capture".to_owned(),
        ));
    }
    if let Some(older) = current
        && older.file != file
    {
        storage::delete(&older.path()).await?;
    }

    Ok(Captured::Kept)
}

/// The Box's capture cannot be read, so no newer snapshot can keep what it had: it is set aside
/// as it is, file and row, and the next snapshot starts a new capture. Nothing removes a capture
/// set aside (`archives::capture_of` and the delete pass it by, `expire` takes deleted Boxes'
/// archives alone), and the Box's statistics page names it.
async fn set_aside(capture: &Archive, why: &str) -> laravel::Result<()> {
    tracing::warn!(archive = capture.id, file = %capture.file, %why, "a Box's capture cannot be read; it is set aside and a new one starts");
    update!(Archive::query().filter(Archive::id.eq(capture.id) & Archive::file.eq(&capture.file)) {
        unreadable: Some(why),
    })
    .await?;

    Ok(())
}

/// Whether the tar arrived whole: as the Box packed it, and so it decompresses again.
async fn fetched(name: &BoxName, partial: &str, packed: &box_tar::Tar) -> laravel::Result<bool> {
    for _ in 0..FETCH_TRIES {
        if let Fetched::Ran(Some(arrived), _) = box_tar::fetch(name, TarFile::Capture, partial).await?
            && arrived == *packed
        {
            return Ok(box_tar::verify(partial).await? == *packed);
        }
    }

    Ok(false)
}

/// What the Box says of its session files now, or `None` when it said nothing the Kitchen reads.
async fn fingerprint(name: &BoxName) -> laravel::Result<Option<String>> {
    let asked = sc::connect(name, "bash -s -- fingerprint")?
        .input(box_tar::FINGERPRINT)
        .timeout(1.minutes())
        .run()
        .await;
    let Ok(result) = asked else {
        return Ok(None);
    };
    if !result.successful() {
        return Ok(None);
    }
    let output = result.output();
    let answer = output.trim();
    let hex = answer.len() == 64 && answer.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));

    Ok((hex || answer == "none").then(|| answer.to_owned()))
}

struct Snapshot<'a> {
    file: &'a str,
    bytes: u64,
    tar_sha256: &'a str,
    tar_bytes: u64,
    fingerprint: &'a str,
}

/// Points the Box's capture at the new snapshot. With a capture there already, only while it is
/// still the one read and still not deleted: a delete that finished meanwhile wins. A new tar
/// starts the index's tries of the file again.
async fn keep(record: &BoxRecord, current: Option<&Archive>, snapshot: &Snapshot<'_>) -> laravel::Result<bool> {
    let now = Timestamp::from(laravel::now());
    let launcher_alone = !record.audience().admits_others();
    if let Some(current) = current {
        let changed = update!(Archive::query().filter(
            Archive::id.eq(current.id) & Archive::deleted_at.is_null() & Archive::file.eq(&current.file)
        ) {
            file: snapshot.file,
            bytes: snapshot.bytes,
            tar_sha256: snapshot.tar_sha256,
            tar_bytes: snapshot.tar_bytes,
            fingerprint: Some(snapshot.fingerprint),
            captured_at: Some(now),
            launcher_alone: launcher_alone,
            index_attempts: 0,
            index_error: None::<String>,
            index_retry_at: None::<Timestamp>,
        })
        .await?;
        return Ok(changed == 1);
    }

    db::transaction(async |_tx| {
        if archives::capture_of(record).await?.is_some() {
            return Ok(false);
        }
        create!(Archive {
            file: snapshot.file,
            machine: &record.machine,
            box_id: record.id,
            user_id: record.user_id,
            owner: &record.owner,
            repo: &record.repo,
            kind: &record.kind,
            number: record.number,
            branch: &record.branch,
            title: &record.title,
            launched_at: record.launched_at,
            bytes: snapshot.bytes,
            tar_sha256: snapshot.tar_sha256,
            tar_bytes: snapshot.tar_bytes,
            launcher_alone: launcher_alone,
            fingerprint: Some(snapshot.fingerprint),
            captured_at: Some(now),
        })
        .await?;

        Ok(true)
    })
    .await
}

/// A Box's Machine that two listings that worked, `MISSING_FOR` apart and none between them
/// listing it, do not list, and that no job of the Kitchen is busy with, went outside the
/// Kitchen: its capture becomes its archive. One listing is not enough: losing a capture ends
/// the live redaction of what the Box was given, and a Box that still runs must keep it.
async fn promote_lost(machines: &[Machine]) -> laravel::Result<()> {
    let now = Timestamp::from(laravel::now());
    let captures = Archive::query()
        .filter(Archive::deleted_at.is_null() & Archive::box_id.is_not_null() & Archive::unreadable.is_null())
        .get()
        .await?;
    for mut archive in captures {
        let Some(record) = BoxRecord::find(archive.box_id.unwrap_or_default()).await? else {
            continue;
        };
        let listed = machines.iter().any(|machine| machine.name == record.machine);
        if listed || jobs::unfinished(&record.machine).await?.is_some() {
            if archive.missing_since.is_some() {
                update!(archive {
                    missing_since: None::<Timestamp>
                })
                .await?;
            }
            continue;
        }
        match archive.missing_since {
            None => {
                update!(archive {
                    missing_since: Some(now)
                })
                .await?;
            }
            Some(since) if now.duration_since(since) >= MISSING_FOR.try_into()? => {
                archives::lose(&archive, &record).await?;
                tracing::info!(machine = %record.machine, archive = archive.id, "a Box went outside the Kitchen; its last capture is its archive");
            }
            Some(_) => {}
        }
    }

    Ok(())
}

/// Captures a Box right before it stops, best effort: whatever happens, the stop goes on.
pub async fn before_stop(name: &BoxName) {
    let record = match BoxRecord::first_where(BoxRecord::machine.eq(name.as_str())).await {
        Ok(Some(record)) => record,
        _ => return,
    };
    match within(&record, STOP_LIMIT).await {
        Ok(Captured::Failed(why)) => tracing::warn!(machine = %record.machine, %why, "no capture before the stop"),
        Err(error) => tracing::warn!(machine = %record.machine, %error, "no capture before the stop"),
        Ok(_) => {}
    }
}
