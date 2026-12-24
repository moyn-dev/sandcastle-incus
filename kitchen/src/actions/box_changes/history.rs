//! What each Launch changed: a state as parts with values, the parts that changed between the
//! state before and after a Launch, what the preview expected, and where the two differ.

use std::collections::{BTreeMap, BTreeSet};

use laravel::model::create;
use laravel::time::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use super::failed::{self, FailedUpdate};
use super::preview::{
    self, BOX_SCRIPTS, Blobs, Built, Group, INSTRUCTIONS, is_script, plugin_versions, set_commits, short,
    versions_phrase,
};
use super::sources;
use super::state::{self, BoxState, Choice, Harness, Observed, hex};
use super::upstream::Known;
use super::{HISTORY_DAYS, HISTORY_KEPT};
use crate::models::{BoxId, BoxRecord, Job, JobLine, KitchenFile, LaunchChange, LaunchOutcome};

/// The T3 that answers, which only a relaunch that restarts T3 changes.
pub const T3_RUNNING: &str = "T3 (running)";

/// The value of a part, as the history compares it before and after a Launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartChange {
    pub group: Group,
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
    /// A skill pack turned on or off on this Box (`sc-skills`) between the two states: the change
    /// is that choice's, not a surprise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turned: Option<Turned>,
}

/// What became of a pack's choice on the Box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Turned {
    On,
    Off,
    /// The choice was taken away: the pack follows the default again.
    Default,
}

impl From<Option<Choice>> for Turned {
    fn from(choice: Option<Choice>) -> Self {
        match choice {
            Some(Choice::On) => Self::On,
            Some(Choice::Off) => Self::Off,
            None => Self::Default,
        }
    }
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

/// What changed between two states, part by part. A skill pack turned on or off on the Box between
/// them is a change of its own, marked with the choice it has now, also when its version stayed.
pub fn changes(before: Option<&BoxState>, after: &BoxState) -> Vec<PartChange> {
    let turned: BTreeMap<&str, Turned> = before
        .into_iter()
        .flat_map(|before| {
            sources::pack_names().filter_map(move |name| {
                let now = after.packs.get(name).copied();
                (before.packs.get(name).copied() != now).then_some((name, Turned::from(now)))
            })
        })
        .collect();
    let before = before.map(parts).unwrap_or_default();
    let after = parts(after);
    let packs = turned.keys().map(|name| (Group::SkillPacks, (*name).to_owned()));
    let keys: BTreeSet<(Group, String)> = before.keys().chain(after.keys()).cloned().chain(packs).collect();
    keys.into_iter()
        .filter_map(|key| {
            let (from, to) = (before.get(&key), after.get(&key));
            let turned = match key.0 {
                Group::SkillPacks => turned.get(key.1.as_str()).copied(),
                _ => None,
            };
            (from != to || turned.is_some()).then(|| PartChange {
                group: key.0,
                name: key.1,
                from: from.cloned(),
                to: to.cloned(),
                turned,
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
            turned: None,
        })
        .collect()
}

/// Where the result differs from the preview: a part it expected to change that did not, or did
/// to another version, and a part that changed unexpected. [`T3_RUNNING`] is the restart's, and a
/// pack turned on or off on the Box meanwhile is that choice's.
pub fn differences(expected: &[PartChange], changes: &[PartChange]) -> Vec<Difference> {
    let turned = |want: &PartChange| {
        changes
            .iter()
            .any(|change| change.turned.is_some() && change.group == want.group && change.name == want.name)
    };
    let mut found = Vec::new();
    for want in expected.iter().filter(|want| !turned(want)) {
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
                    && wanted != got =>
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
    for change in changes.iter().filter(|change| change.turned.is_none()) {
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

/// What an attempt of a Launch noted at its start, to count its changes from.
pub struct Begun {
    /// The job's last log line before this attempt: an earlier attempt's lines are not this one's.
    after_line: u64,
    update_t3: bool,
    started_at: Timestamp,
    /// `None` when the state before could not be read.
    noted: Option<Noted>,
}

struct Noted {
    record: BoxRecord,
    before: Option<Observed>,
    expected: Vec<PartChange>,
}

/// The state before a Launch: the last one kept, which the T3 tick reads at most `READ_EVERY` ago
/// of a running Box. It runs no `sc`, so a Launch's commands stay as they were. Never fails the
/// Launch: any error is a line in the Kitchen's own log.
pub async fn launch_begins(job: &Job, update_t3: bool) -> Begun {
    let after_line = match JobLine::query()
        .filter(JobLine::job_id.eq(job.id))
        .order_by(JobLine::id.desc())
        .first()
        .await
    {
        Ok(line) => line.map_or(0, |line| line.id),
        Err(error) => {
            tracing::warn!(machine = %job.machine, %error, "the log before a Launch was not read");
            0
        }
    };
    let noted = match begins(job, update_t3).await {
        Ok(noted) => noted,
        Err(error) => {
            tracing::warn!(machine = %job.machine, %error, "the state before a Launch was not read");
            None
        }
    };
    Begun {
        after_line,
        update_t3,
        started_at: Timestamp::from(laravel::now()),
        noted,
    }
}

async fn begins(job: &Job, update_t3: bool) -> laravel::Result<Option<Noted>> {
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
    // Only Update T3 moves the T3 that runs; a plain relaunch installs the newest beside it.
    let expected = expected(&built)
        .into_iter()
        .filter(|want| update_t3 || want.name != sources::T3_LABEL)
        .collect();
    Ok(Some(Noted {
        record,
        expected,
        before,
    }))
}

/// After a Launch ended: the Box's state now, kept, and one history row with what changed. Only a
/// Launch that is done asks the Box, which then runs; a failed one's row has no changes.
pub async fn launch_ended(job: &Job, begun: Begun, outcome: LaunchOutcome) {
    let noted = match begun.noted {
        Some(noted) => Ok(Some(noted)),
        None => unbegun(job).await,
    };
    let result = match noted {
        Ok(Some(noted)) => {
            let attempt = Attempt {
                after_line: begun.after_line,
                update_t3: begun.update_t3,
                started_at: begun.started_at,
            };
            ended(job, attempt, noted, outcome).await
        }
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        tracing::warn!(machine = %job.machine, %error, "what a Launch changed was not recorded");
    }
}

/// A Launch whose start noted nothing (the state before could not be read): its row still says
/// what failed, counted from no expectation.
async fn unbegun(job: &Job) -> laravel::Result<Option<Noted>> {
    let Some(record) = BoxRecord::query()
        .filter(BoxRecord::machine.eq(&job.machine))
        .first()
        .await?
    else {
        return Ok(None);
    };
    let before = state::last(&record).await?;
    Ok(Some(Noted {
        record,
        before,
        expected: Vec::new(),
    }))
}

/// What `ended` needs of an attempt besides what it noted.
struct Attempt {
    after_line: u64,
    update_t3: bool,
    started_at: Timestamp,
}

/// The failed updates this attempt's own stored log lines name: an earlier attempt that failed
/// prints a line this one, which installed the tool, never prints again.
async fn failed_updates(job: &Job, after_line: u64) -> laravel::Result<Vec<FailedUpdate>> {
    let lines = JobLine::query()
        .filter(JobLine::job_id.eq(job.id) & JobLine::id.gt(after_line))
        .order_by(JobLine::id.asc())
        .get()
        .await?;
    Ok(failed::of_lines(lines.iter().map(|line| line.text.as_str())))
}

async fn ended(job: &Job, attempt: Attempt, noted: Noted, outcome: LaunchOutcome) -> laravel::Result<()> {
    let Noted {
        record,
        before,
        expected,
    } = noted;
    let Attempt {
        after_line,
        update_t3,
        started_at,
    } = attempt;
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
    // A job's second attempt replaces the row of its first: one Launch, one row.
    LaunchChange::query()
        .filter(LaunchChange::job_id.eq(job.id))
        .delete()
        .await?;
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
        failed_updates: serde_json::to_string(&failed_updates(job, after_line).await?)?,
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
    /// The tools the Launch tried to move that stayed at their old version, and why.
    pub failed_updates: Vec<FailedUpdate>,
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
                failed_updates: serde_json::from_str(&row.failed_updates).unwrap_or_default(),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::box_changes::state::Plugins;

    /// A Box with Claude Code alone and pstack at `version`, or without it.
    fn with_pstack(version: Option<&str>, choice: Option<Choice>) -> BoxState {
        let pstack = sources::plugins()
            .iter()
            .find(|plugin| plugin.name == "pstack")
            .unwrap();
        BoxState {
            agents: vec![Harness::Claude],
            plugins: Plugins {
                claude: Some(
                    version
                        .map(|version| (pstack.id.clone(), Some(version.to_owned())))
                        .into_iter()
                        .collect(),
                ),
                codex: None,
            },
            packs: choice.map(|choice| ("pstack".to_owned(), choice)).into_iter().collect(),
            ..BoxState::default()
        }
    }

    fn pstack_expected(to: &str) -> PartChange {
        PartChange {
            group: Group::SkillPacks,
            name: "pstack".into(),
            from: Some("1.0.0".into()),
            to: Some(to.into()),
            turned: None,
        }
    }

    #[test]
    fn a_pack_turned_off_on_the_box_meanwhile_is_that_choice_and_no_difference() {
        let before = with_pstack(Some("1.0.0"), None);
        let after = with_pstack(None, Some(Choice::Off));

        let changes = changes(Some(&before), &after);

        assert_eq!(
            changes,
            [PartChange {
                group: Group::SkillPacks,
                name: "pstack".into(),
                from: Some("1.0.0".into()),
                to: None,
                turned: Some(Turned::Off),
            }]
        );
        assert_eq!(differences(&[pstack_expected("1.0.1")], &changes), []);
        assert_eq!(
            differences(&[], &changes),
            [],
            "a removal nobody expected is still the choice's"
        );
    }

    #[test]
    fn a_pack_turned_on_again_or_back_to_the_default_is_shown_also_when_its_version_stayed() {
        let off = with_pstack(Some("1.0.0"), Some(Choice::Off));
        let on = with_pstack(Some("1.0.0"), Some(Choice::On));
        let default = with_pstack(Some("1.0.1"), None);

        let turned_on = changes(Some(&off), &on);
        assert_eq!(turned_on.len(), 1);
        assert_eq!(
            (
                turned_on[0].from.as_deref(),
                turned_on[0].to.as_deref(),
                turned_on[0].turned
            ),
            (Some("1.0.0"), Some("1.0.0"), Some(Turned::On))
        );
        assert_eq!(differences(&[pstack_expected("1.0.1")], &turned_on), []);
        assert_eq!(changes(Some(&on), &default)[0].turned, Some(Turned::Default));
    }

    #[test]
    fn without_a_change_of_choice_a_pack_that_differs_from_the_preview_is_a_difference() {
        let before = with_pstack(Some("1.0.0"), Some(Choice::On));
        let after = with_pstack(None, Some(Choice::On));

        let changes = changes(Some(&before), &after);

        assert_eq!(changes[0].turned, None);
        assert_eq!(
            differences(&[], &changes),
            [Difference {
                group: Group::SkillPacks,
                name: "pstack".into(),
                expected: None,
                got: Some("removed".into()),
            }]
        );
        assert!(
            super::changes(None, &with_pstack(None, Some(Choice::Off))).is_empty(),
            "a Box never read before has no choice that changed"
        );
    }

    #[test]
    fn a_kept_change_from_before_the_choice_reads_back_without_one() {
        let row: Vec<PartChange> =
            serde_json::from_str(r#"[{"group":"skill_packs","name":"pstack","from":"1.0.0","to":"1.0.1"}]"#).unwrap();
        assert_eq!(row, [pstack_expected("1.0.1")]);
        assert!(!serde_json::to_string(&row).unwrap().contains("turned"));
    }
}
