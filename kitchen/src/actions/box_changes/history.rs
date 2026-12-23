//! What each Launch changed: a state as parts with values, the parts that changed between the
//! state before and after a Launch, what the preview expected, and where the two differ.

use std::collections::{BTreeMap, BTreeSet};

use laravel::model::create;
use laravel::time::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use super::preview::{
    self, BOX_SCRIPTS, Blobs, Built, Group, INSTRUCTIONS, is_script, plugin_versions, satisfies, set_commits, short,
    versions_phrase,
};
use super::sources;
use super::state::{self, BoxState, Harness, Observed, hex};
use super::upstream::Known;
use super::{HISTORY_DAYS, HISTORY_KEPT};
use crate::models::{BoxId, BoxRecord, Job, KitchenFile, LaunchChange, LaunchOutcome};

/// The T3 that answers, which only a relaunch that restarts T3 changes.
pub const T3_RUNNING: &str = "T3 (running)";

/// The value of a part, as the history compares it before and after a Launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartChange {
    pub group: Group,
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// Each part of a state with the value the history compares, by group and name.
pub fn parts(state: &BoxState) -> BTreeMap<(Group, String), String> {
    let mut parts = BTreeMap::new();
    if let Some(tools) = &state.tools {
        for tool in sources::tools() {
            if let Some(version) = tools.get(&tool.mise) {
                parts.insert((Group::Tools, tool.label.clone()), version.clone());
            }
        }
    }
    if let Some(running) = &state.t3_running {
        parts.insert((Group::Tools, T3_RUNNING.into()), running.clone());
    }
    for plugin in sources::plugins() {
        if let Some(phrase) = versions_phrase(&plugin_versions(state, plugin)) {
            parts.insert((Group::SkillPacks, plugin.name.clone()), phrase);
        }
    }
    for set in sources::skill_sets() {
        let commits: Vec<(Harness, Option<String>)> = set_commits(state, set)
            .into_iter()
            .map(|(harness, commit)| (harness, commit.as_deref().map(short)))
            .collect();
        if let Some(phrase) = versions_phrase(&commits) {
            parts.insert((Group::SkillPacks, set.name.clone()), phrase);
        }
    }
    let mut skills: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for copies in state.skills.values() {
        for (name, copy) in copies {
            skills
                .entry(name)
                .or_default()
                .extend(copy.files.values().map(String::as_str));
        }
    }
    for (name, digests) in skills {
        parts.insert((Group::KitchenSkills, name.to_owned()), digest_of(&digests));
    }
    for name in INSTRUCTIONS {
        if let Some(digest) = state.sent.get(*name) {
            parts.insert((Group::Instructions, (*name).to_owned()), short(digest));
        }
    }
    let scripts: Vec<&str> = state
        .sent
        .iter()
        .filter(|(path, _)| is_script(path))
        .flat_map(|(path, digest)| [path.as_str(), digest.as_str()])
        .collect();
    if !scripts.is_empty() {
        parts.insert((Group::Instructions, BOX_SCRIPTS.into()), digest_of(&scripts));
    }
    parts
}

fn digest_of(words: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut sha = Sha256::new();
    for word in words {
        sha.update(word.as_bytes());
        sha.update(b"\0");
    }
    hex(&sha.finalize()[..4])
}

/// What changed between two states, part by part.
pub fn changes(before: Option<&BoxState>, after: &BoxState) -> Vec<PartChange> {
    let before = before.map(parts).unwrap_or_default();
    let after = parts(after);
    let keys: BTreeSet<&(Group, String)> = before.keys().chain(after.keys()).collect();
    keys.into_iter()
        .filter_map(|key| {
            let (from, to) = (before.get(key), after.get(key));
            (from != to).then(|| PartChange {
                group: key.0,
                name: key.1.clone(),
                from: from.cloned(),
                to: to.cloned(),
            })
        })
        .collect()
}

/// What the preview at a Launch's start expected to change.
pub fn expected(built: &Built) -> Vec<PartChange> {
    built
        .entries
        .iter()
        .filter(|entry| entry.change.counts())
        .map(|entry| PartChange {
            group: entry.group,
            name: entry.name.clone(),
            from: entry.from.clone(),
            to: entry.to.clone(),
        })
        .collect()
}

/// Whether a part ended at the version the preview expected. A tool's pin may be a prefix, as
/// node's "24" is of "24.1.0"; a pack on several harnesses must have it on each.
fn reached(group: Group, expected: &str, got: &str) -> bool {
    got == expected || (group == Group::Tools && satisfies(got, expected))
}

/// Where the result differs from the preview: a part it expected to change that did not, or did
/// to another version, and a part that changed unexpected. [`T3_RUNNING`] is the restart's.
pub fn differences(expected: &[PartChange], changes: &[PartChange]) -> Vec<Difference> {
    let mut found = Vec::new();
    for want in expected {
        match changes
            .iter()
            .find(|change| change.group == want.group && change.name == want.name)
        {
            None => found.push(Difference {
                group: want.group,
                name: want.name.clone(),
                expected: want.to.clone().or_else(|| Some("a change".into())),
                got: None,
            }),
            Some(change)
                if matches!(want.group, Group::Tools | Group::SkillPacks)
                    && let (Some(wanted), Some(got)) = (&want.to, &change.to)
                    && !reached(want.group, wanted, got) =>
            {
                found.push(Difference {
                    group: want.group,
                    name: want.name.clone(),
                    expected: want.to.clone(),
                    got: change.to.clone(),
                });
            }
            Some(_) => {}
        }
    }
    for change in changes {
        let expected = expected
            .iter()
            .any(|want| want.group == change.group && want.name == change.name)
            || (change.name == T3_RUNNING && expected.iter().any(|want| want.name == sources::T3_LABEL));
        if !expected {
            found.push(Difference {
                group: change.group,
                name: change.name.clone(),
                expected: None,
                got: change.to.clone().or_else(|| Some("removed".into())),
            });
        }
    }
    found
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Difference {
    pub group: Group,
    pub name: String,
    /// What the preview expected; `None` when it expected no change.
    pub expected: Option<String>,
    /// What the Box has after the Launch; `None` when the part did not change.
    pub got: Option<String>,
}

/// What a Launch noted at its start, to count its changes from.
pub struct Begun {
    record: BoxRecord,
    before: Option<Observed>,
    expected: Vec<PartChange>,
    started_at: Timestamp,
    update_t3: bool,
}

/// The state before a Launch: the last one kept, which the T3 tick reads at most `READ_EVERY` ago
/// of a running Box. It runs no `sc`, so a Launch's commands stay as they were. Never fails the
/// Launch: any error is a line in the Kitchen's own log.
pub async fn launch_begins(job: &Job, update_t3: bool) -> Option<Begun> {
    match begins(job, update_t3).await {
        Ok(begun) => begun,
        Err(error) => {
            tracing::warn!(machine = %job.machine, %error, "the state before a Launch was not read");
            None
        }
    }
}

async fn begins(job: &Job, update_t3: bool) -> laravel::Result<Option<Begun>> {
    let Some(record) = BoxRecord::query()
        .filter(BoxRecord::machine.eq(&job.machine))
        .first()
        .await?
    else {
        return Ok(None);
    };
    super::remember_files().await?;
    let before = state::last(&record).await?;
    let known = Known::read(&before.iter().collect::<Vec<_>>(), false).await?;
    let built = preview::build(
        before.as_ref().map(|observed| &observed.state),
        &known,
        &Blobs::new(),
        false,
    );
    Ok(Some(Begun {
        record,
        expected: expected(&built),
        before,
        started_at: Timestamp::from(laravel::now()),
        update_t3,
    }))
}

/// After a Launch ended: the Box's state now, kept, and one history row with what changed. Only a
/// Launch that is done asks the Box, which then runs; a failed one's row has no changes.
pub async fn launch_ended(job: &Job, begun: Option<Begun>, outcome: LaunchOutcome) {
    let Some(begun) = begun else {
        return;
    };
    if let Err(error) = ended(job, begun, outcome).await {
        tracing::warn!(machine = %job.machine, %error, "what a Launch changed was not recorded");
    }
}

async fn ended(job: &Job, begun: Begun, outcome: LaunchOutcome) -> laravel::Result<()> {
    let Begun {
        record,
        before,
        expected,
        started_at,
        update_t3,
    } = begun;
    let after = match outcome {
        LaunchOutcome::Done => state::read(&record.machine).await?,
        LaunchOutcome::Failed => None,
    };
    if let Some(after) = &after {
        state::keep(&record, after).await?;
    }
    let (changes, differences) = match &after {
        Some(after) => {
            let changes = changes(before.as_ref().map(|observed| &observed.state), after);
            let differences = differences(&expected, &changes);
            (changes, differences)
        }
        None => (Vec::new(), Vec::new()),
    };
    create!(LaunchChange {
        box_id: record.id,
        job_id: job.id,
        machine: record.machine.clone(),
        update_t3,
        outcome,
        read_after: after.is_some(),
        started_at,
        ended_at: Timestamp::from(laravel::now()),
        before_at: before.as_ref().map(|observed| observed.observed_at),
        changes: serde_json::to_string(&changes)?,
        expected: serde_json::to_string(&expected)?,
        differences: serde_json::to_string(&differences)?,
    })
    .await?;
    prune(record.id).await
}

/// A year of history and at most [`HISTORY_KEPT`] rows per Box; file contents nobody saw in a year.
async fn prune(box_id: u64) -> laravel::Result<()> {
    let cutoff = Timestamp::from(laravel::now())
        .checked_sub(SignedDuration::from_hours(24 * HISTORY_DAYS))
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    LaunchChange::query()
        .filter(LaunchChange::ended_at.lt(cutoff))
        .delete()
        .await?;
    let older: Vec<u64> = LaunchChange::query()
        .filter(LaunchChange::box_id.eq(box_id))
        .order_by(LaunchChange::id.desc())
        .get()
        .await?
        .into_iter()
        .skip(HISTORY_KEPT)
        .map(|row| row.id)
        .collect();
    if !older.is_empty() {
        LaunchChange::query()
            .filter(LaunchChange::id.is_in(older))
            .delete()
            .await?;
    }
    KitchenFile::query()
        .filter(KitchenFile::seen_at.lt(cutoff))
        .delete()
        .await?;
    Ok(())
}

/// One Launch as the history shows it.
#[derive(Debug, Clone, Serialize)]
pub struct Launched {
    pub job: u64,
    pub update_t3: bool,
    pub outcome: LaunchOutcome,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    /// When the state the changes count from was read; `None`: the Box had not said, so every part
    /// it has counts as new.
    pub before_at: Option<Timestamp>,
    pub changes: Vec<PartChange>,
    pub differences: Vec<Difference>,
    /// Whether the Box was read after the Launch: a failed Launch's Box is not, nor one that did
    /// not answer.
    pub read_after: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct History {
    pub machine: String,
    pub box_id: String,
    pub launches: Vec<Launched>,
}

/// The Box's Launches, newest first.
pub async fn history(record: &BoxRecord) -> laravel::Result<History> {
    let rows = LaunchChange::query()
        .filter(LaunchChange::box_id.eq(record.id))
        .order_by(LaunchChange::id.desc())
        .get()
        .await?;
    Ok(History {
        machine: record.machine.clone(),
        box_id: BoxId(record.id).to_string(),
        launches: rows
            .into_iter()
            .map(|row| Launched {
                read_after: row.read_after,
                job: row.job_id,
                update_t3: row.update_t3,
                outcome: row.outcome,
                started_at: row.started_at,
                ended_at: row.ended_at,
                before_at: row.before_at,
                changes: serde_json::from_str(&row.changes).unwrap_or_default(),
                differences: serde_json::from_str(&row.differences).unwrap_or_default(),
            })
            .collect(),
    })
}
