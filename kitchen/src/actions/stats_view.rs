//! Who sees which Box's statistics (#427), and the rows of the page across Boxes. A live Box's
//! statistics are seen by whoever sees the Box (`Viewer::find_box`, the rule of its Sessions
//! page); a deleted Box's by whoever may read its archive (`archives::readable`). Nothing here
//! runs `sc`.

use std::collections::{BTreeMap, HashMap};

use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::actions::archives;
use crate::actions::box_list;
use crate::actions::box_stats::{self, AgentStats, BoxStats, ModelStats, Range, Window};
use crate::actions::github::GitHubSource;
use crate::actions::launch::LaunchTarget;
use crate::actions::visibility::Viewer;
use crate::models::{Archive, BoxId, BoxRecord, KitchenPolicy, User};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Live,
    Deleted,
}

/// A Box the person may see the statistics of.
#[derive(Debug, Clone)]
pub struct Subject {
    pub machine: String,
    pub box_id: Option<u64>,
    pub title: Option<String>,
    pub target: LaunchTarget,
    pub state: State,
    /// The archive a deleted Box is read through.
    pub archive: Option<u64>,
    /// The person may open the Box's T3.
    pub reach: bool,
}

impl Subject {
    pub fn id(&self) -> Option<BoxId> {
        self.box_id.map(BoxId)
    }
}

/// The Box `machine` as the person may see its statistics. With `archive`, the deleted Box of
/// that archive, whose machine must be `machine`: a live Box that has the name now is another
/// Box. Without it, the live Box of the name, else its newest deleted one. Anything the person
/// may not see is a `404`.
pub async fn find(
    source: GitHubSource<'_>,
    user: &User,
    machine: &str,
    archive: Option<u64>,
) -> laravel::Result<Subject> {
    if let Some(id) = archive {
        return deleted(source, user, id, machine).await;
    }
    if BoxRecord::query()
        .filter(BoxRecord::machine.eq(machine))
        .exists()
        .await?
    {
        let mut viewer = Viewer::new(source, user);
        let record = viewer.find_box(machine).await?;
        let access = viewer
            .access(record.user_id, record.audience(), &record.target()?.repository)
            .await?;

        return Ok(Subject {
            machine: record.machine.clone(),
            box_id: Some(record.id),
            title: record.title.clone(),
            target: record.target()?,
            state: State::Live,
            archive: None,
            reach: access.can_reach(),
        });
    }
    let newest = Archive::query()
        .filter(Archive::machine.eq(machine) & Archive::deleted_at.is_not_null())
        .order_by(Archive::deleted_at.desc())
        .order_by(Archive::id.desc())
        .first()
        .await?
        .or_abort(404)?;

    deleted(source, user, newest.id, machine).await
}

async fn deleted(source: GitHubSource<'_>, user: &User, id: u64, machine: &str) -> laravel::Result<Subject> {
    let (archive, _) = archives::readable(source, user, id).await?;
    if archive.machine != machine {
        return Err(laravel::abort(404));
    }

    Ok(Subject {
        machine: archive.machine.clone(),
        box_id: archive.box_id,
        title: archive.title.clone(),
        target: archive.target()?,
        state: State::Deleted,
        archive: Some(archive.id),
        reach: false,
    })
}

/// The statistics of a Box over a range. A deleted Box from before IDs were kept has none.
pub async fn stats_of(subject: &Subject, range: Range) -> laravel::Result<BoxStats> {
    match subject.box_id {
        Some(id) => box_stats::of(id, range).await,
        None => Ok(box_stats::compute(
            &Window::new(range, Timestamp::from(laravel::now())),
            &[],
            &[],
            Timestamp::from(laravel::now()),
        )),
    }
}

/// One row of the page across Boxes.
#[derive(Debug, Clone, Serialize)]
pub struct StatsRow {
    pub machine: String,
    pub box_id: Option<BoxId>,
    pub title: Option<String>,
    pub launcher: Option<String>,
    pub mine: bool,
    pub state: State,
    pub href: String,
    pub cpu_percent: Option<f64>,
    pub memory_bytes: Option<i64>,
    pub memory_limit_bytes: Option<i64>,
    /// Disk read and written, network received and sent, in the range.
    pub io_bytes: i64,
    pub tokens: i64,
    pub tool_calls: i64,
    pub tool_errors: i64,
    pub sampled_at: Option<Timestamp>,
    pub stale: bool,
}

#[derive(Debug, Serialize)]
pub struct Overview {
    /// The person is a Kitchen admin: the totals cover Boxes that have no row.
    pub everyone: bool,
    pub boxes: Vec<StatsRow>,
    pub models: Vec<ModelStats>,
    pub agents: Vec<AgentStats>,
    /// Boxes counted in `models` and `agents` that have no row because the person may not see
    /// them. Always 0 for anyone but a Kitchen admin.
    pub others: usize,
}

/// The Boxes the person sees that have samples in the range: their own, other people's in
/// repositories they can read, and deleted ones they may read the archive of and that were
/// deleted in the range. A GitHub that does not answer hides other people's rows
/// (`Viewer::github_error`).
///
/// A Kitchen admin is no reader of every repository, and a launcher-alone Box does not exist to
/// anyone but its launcher. So an admin gets the same rows, and every other Box whose audience
/// admits others only adds to the totals, without a row or a name (`others` counts them); a
/// launcher-alone Box of someone else counts nowhere.
pub async fn overview(viewer: &mut Viewer<'_>, range: Range) -> laravel::Result<Overview> {
    let user = viewer.user;
    let everyone = user.can(KitchenPolicy::administer, ()).await?;
    let window = Window::new(range, Timestamp::from(laravel::now()));

    let mut candidates: Vec<Candidate> = Vec::new();
    for record in BoxRecord::query().order_by(BoxRecord::launched_at.desc()).get().await? {
        let seen = viewer
            .lists(record.user_id, record.audience(), &record.target()?.repository)
            .await?
            .can_see();
        if seen || (everyone && record.audience().admits_others()) {
            candidates.push(Candidate {
                machine: record.machine,
                box_id: record.id,
                title: record.title,
                user_id: record.user_id,
                state: State::Live,
                archive: None,
                row: seen,
            });
        }
    }
    let readable: Vec<Archive> = box_list::deleted(viewer)
        .await?
        .into_iter()
        .map(|(archive, _)| archive)
        .collect();
    let counted: Vec<Archive> = match everyone {
        true => archives::deleted()
            .await?
            .into_iter()
            .filter(|archive| archive.audience().admits_others() && !readable.iter().any(|r| r.id == archive.id))
            .collect(),
        false => Vec::new(),
    };
    let archives = readable
        .into_iter()
        .map(|archive| (archive, true))
        .chain(counted.into_iter().map(|archive| (archive, false)));
    for (archive, row) in archives {
        let Some(box_id) = archive.box_id else { continue };
        if archive.deleted_at.is_some_and(|at| at >= window.from) {
            candidates.push(Candidate {
                machine: archive.machine,
                box_id,
                title: archive.title,
                user_id: archive.user_id,
                state: State::Deleted,
                archive: Some(archive.id),
                row,
            });
        }
    }

    let launchers: HashMap<u64, String> = if candidates.iter().all(|candidate| !candidate.row) {
        HashMap::new()
    } else {
        let ids: Vec<u64> = candidates
            .iter()
            .filter(|candidate| candidate.row)
            .map(|candidate| candidate.user_id)
            .collect();
        User::query()
            .filter(User::id.is_in(ids))
            .get()
            .await?
            .into_iter()
            .map(|user| (user.id, user.login))
            .collect()
    };

    let mut boxes = Vec::new();
    let mut models: BTreeMap<(String, String), ModelStats> = BTreeMap::new();
    let mut agents: BTreeMap<String, AgentStats> = BTreeMap::new();
    let mut others = 0;
    for candidate in candidates {
        let stats = box_stats::of(candidate.box_id, range).await?;
        if !stats.has_samples() {
            continue;
        }
        for model in &stats.models {
            let sum = models
                .entry((model.agent.clone(), model.model.clone()))
                .or_insert_with(|| ModelStats {
                    input_tokens: 0,
                    output_tokens: 0,
                    cached_tokens: 0,
                    ..model.clone()
                });
            sum.input_tokens += model.input_tokens;
            sum.output_tokens += model.output_tokens;
            sum.cached_tokens += model.cached_tokens;
        }
        for agent in &stats.agents {
            let sum = agents.entry(agent.agent.clone()).or_insert_with(|| AgentStats {
                agent: agent.agent.clone(),
                ..AgentStats::default()
            });
            sum.input_tokens += agent.input_tokens;
            sum.output_tokens += agent.output_tokens;
            sum.cached_tokens += agent.cached_tokens;
            sum.tool_calls += agent.tool_calls;
            sum.tool_errors += agent.tool_errors;
            sum.prompts += agent.prompts;
            sum.threads += agent.threads;
        }
        if !candidate.row {
            others += 1;
            continue;
        }
        let totals = &stats.totals;
        let archive = candidate.archive.map(|id| format!("&archive={id}")).unwrap_or_default();
        boxes.push(StatsRow {
            href: format!("/boxes/{}/stats?range={}{archive}", candidate.machine, range.as_str()),
            machine: candidate.machine,
            box_id: Some(BoxId(candidate.box_id)),
            title: candidate.title,
            launcher: launchers.get(&candidate.user_id).cloned(),
            mine: candidate.user_id == user.id,
            state: candidate.state,
            cpu_percent: totals.cpu_percent,
            memory_bytes: totals.memory_bytes,
            memory_limit_bytes: stats.memory_limit_bytes,
            io_bytes: totals.disk_read_bytes + totals.disk_write_bytes + totals.net_rx_bytes + totals.net_tx_bytes,
            tokens: totals.tokens,
            tool_calls: totals.tool_calls,
            tool_errors: totals.tool_errors,
            sampled_at: stats.sampled_at,
            stale: stats.stale,
        });
    }
    let by_tokens = |input: i64, output: i64| input + output;
    let mut models: Vec<ModelStats> = models.into_values().collect();
    models.sort_by_key(|m| std::cmp::Reverse(by_tokens(m.input_tokens, m.output_tokens)));
    let mut agents: Vec<AgentStats> = agents.into_values().collect();
    agents.sort_by_key(|a| std::cmp::Reverse(by_tokens(a.input_tokens, a.output_tokens)));

    Ok(Overview {
        everyone,
        boxes,
        models,
        agents,
        others,
    })
}

struct Candidate {
    machine: String,
    box_id: u64,
    title: Option<String>,
    user_id: u64,
    state: State,
    archive: Option<u64>,
    /// The person sees the Box, so it has a row. Without one it is only counted in the totals.
    row: bool,
}
