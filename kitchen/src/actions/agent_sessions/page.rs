//! What a session's page and its judge know of a session beside its own row: what its subagents
//! cost, and where its pull request stands.

use laravel::time::Timestamp;
use serde::Serialize;

use super::counted::{Counted, counted};
use super::{explorer::Source, insights};
use crate::actions::pull_status::{self, PullStatus};
use crate::actions::visibility;
use crate::models::{Agent, AgentSession, User};

/// The subagents of a session, and theirs, rolled up.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Subagents {
    pub count: usize,
    /// How many of them have a price.
    pub priced: usize,
    /// What those cost by list prices; `None` when none has a price.
    pub cost_usd: Option<f64>,
}

/// Every session below `session` in its archive. A thread and the session it runs on are one, and
/// a thread whose session is not in the archive counts only when no native subagent is: T3 lists
/// the subagents of Claude Code that have files of their own.
pub async fn subagents(session: &Counted) -> laravel::Result<Subagents> {
    let rows = AgentSession::query()
        .filter(AgentSession::archive_id.eq(session.session.archive_id))
        .get()
        .await?;
    let mut below: Vec<AgentSession> = Vec::new();
    let mut parents: Vec<(Agent, String)> = std::iter::once(&session.session)
        .chain(&session.thread)
        .map(|row| (row.agent, row.session_key.clone()))
        .collect();
    while let Some((agent, key)) = parents.pop() {
        for row in &rows {
            let is_child = row.agent == agent && row.parent_key.as_ref() == Some(&key);
            let runs_child = agent == Agent::T3
                && row.agent != Agent::T3
                && below
                    .iter()
                    .any(|thread| thread.session_key == key && thread.native_key.as_ref() == Some(&row.session_key));
            if (is_child || runs_child) && !session.has(row.id) && below.iter().all(|found| found.id != row.id) {
                parents.push((row.agent, row.session_key.clone()));
                below.push(row.clone());
            }
        }
    }

    let mut found = counted(below);
    // A child thread that runs on this very session is this session's own work.
    found.retain(|child| child.session.native_key.as_ref() != Some(&session.session.session_key));
    if found.iter().any(|child| child.session.agent != Agent::T3) {
        found.retain(|child| child.session.agent != Agent::T3);
    }
    let ids: Vec<u64> = found.iter().map(|child| child.session.id).collect();
    let costs: Vec<f64> = insights::of_sessions(&ids)
        .await?
        .values()
        .filter_map(insights::Insight::estimated_cost)
        .collect();

    Ok(Subagents {
        count: found.len(),
        priced: costs.len(),
        cost_usd: (!costs.is_empty()).then(|| costs.iter().sum()),
    })
}

/// What GitHub last said of the pull request this session worked on, and when, from the Box list's
/// cache: GitHub is not asked. `None` for a session that sent nothing to GitHub, and for a deleted Box.
/// While the launcher's newest answer for the repository is a refusal, the launcher sees none, as
/// on the Box's card (`pull_status::of`), and neither does work done for no one in particular
/// (`viewer` `None`, the evaluation), whose result the launcher reads (#554).
pub async fn pull(
    source: &Source,
    session: &Counted,
    viewer: Option<&User>,
) -> laravel::Result<Option<(PullStatus, Option<Timestamp>)>> {
    let Source::Live(record) = source else {
        return Ok(None);
    };
    if !session.reached_github() {
        return Ok(None);
    }
    let launcher = viewer.is_none_or(|viewer| viewer.id == record.user_id);
    if launcher && visibility::denied(record.user_id, &record.target()?.repository).await? {
        return Ok(None);
    }

    Ok(pull_status::cached(record)
        .await?
        .and_then(|status| Some((status.pull?, status.checked_at))))
}
