//! What Cleanup's page shows a person, and `sc kitchen cleanup show` prints: its mode and rules,
//! its recent runs, and what is in store for each Box the person may see named.

use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::{Value, json};

use super::readable::{Readable, token_if_any};
use super::{Facts, Outlook, Rules, decide, mode, mode_setting, running, when};
use crate::actions::github::GitHubSource;
use crate::actions::sc::{self, MachineState};
use crate::config::cleanup::Cleanup;
use crate::models::{Archive, BoxRecord, BoxWatch, CleanupMode, CleanupNote, CleanupRun, KitchenPolicy, User};

/// The runs the page shows.
const RUNS: u64 = 20;

/// The props of `Cleanup/Show`.
#[derive(Serialize)]
pub struct Shown {
    pub mode: CleanupMode,
    pub mode_set_by: Option<String>,
    pub mode_set_at: Option<String>,
    pub can_administer: bool,
    pub rules: Value,
    pub running: bool,
    pub runs: Vec<Value>,
    pub boxes: Vec<Value>,
    pub sandcastle_error: Option<String>,
}

/// Everyone signed in reads it. A Box of a repository the person cannot read is not named, and
/// without a GitHub token only their own Boxes are.
pub async fn shown(source: GitHubSource<'_>, user: &User) -> laravel::Result<Shown> {
    let settings = laravel::config();
    let config = settings.section::<Cleanup>();
    let mode = mode().await?;
    let setting = mode_setting().await?;
    let set_by = match setting.as_ref().and_then(|setting| setting.user_id) {
        Some(id) => User::find(id).await?.map(|user| user.login),
        None => None,
    };
    let token = token_if_any(source, user).await?;
    let mut readable = Readable::new(user, token.as_ref());

    let (rules, rules_error) = match Rules::from_config() {
        Ok(rules) => (Some(rules), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let (boxes, sandcastle_error) = match (mode, &rules) {
        (CleanupMode::Off, _) | (_, None) => (Vec::new(), None),
        (_, Some(rules)) => outlooks(rules, &mut readable).await?,
    };

    Ok(Shown {
        mode,
        mode_set_by: set_by,
        mode_set_at: setting.map(|setting| setting.updated_at.to_string()),
        can_administer: user.can(KitchenPolicy::administer, ()).await?,
        rules: json!({
            "idle_days": config.idle_days,
            "stopped_days": config.stopped_days,
            "closed_days": config.closed_days,
            "every_hours": config.every_hours,
            "error": rules_error,
        }),
        running: running().await?.is_some(),
        runs: runs(&mut readable).await?,
        boxes,
        sandcastle_error,
    })
}

async fn runs(readable: &mut Readable<'_>) -> laravel::Result<Vec<Value>> {
    let runs = CleanupRun::query()
        .order_by(CleanupRun::id.desc())
        .limit(RUNS)
        .get()
        .await?;
    let ids: Vec<u64> = runs.iter().map(|run| run.id).collect();
    let notes = CleanupNote::query()
        .filter(CleanupNote::cleanup_run_id.is_in(ids))
        .order_by(CleanupNote::id.asc())
        .get()
        .await?;
    let own: Vec<String> = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(readable.user().id))
        .get()
        .await?
        .into_iter()
        .map(|record| record.machine)
        .collect();
    let alone = others_alone(readable.user()).await?;

    let mut shown = Vec::new();
    for run in &runs {
        let mut lines = Vec::new();
        for note in notes.iter().filter(|note| note.cleanup_run_id == run.id) {
            let visible = own.contains(&note.machine)
                || !alone.contains(&note.machine)
                    && match note.repository() {
                        Ok(Some(repository)) => readable.repository(&repository).await,
                        Ok(None) | Err(_) => false,
                    };
            if visible {
                lines.push(json!({
                    "id": note.id,
                    "machine": note.machine,
                    "what": note.what.words(),
                    "why": note.why,
                }));
            }
        }
        let by = match run.user_id {
            Some(id) => User::find(id).await?.map(|user| user.login),
            None => None,
        };
        shown.push(json!({
            "id": run.id,
            "mode": run.mode,
            "by": by,
            "state": run.state,
            "summary": run.summary,
            "started_at": when(run.started_at),
            "notes": lines,
        }));
    }

    Ok(shown)
}

/// The Boxes of other people that are their launcher's alone, live or deleted, by Machine. A note
/// names its Box, and a note is kept longer than its Box.
async fn others_alone(user: &User) -> laravel::Result<Vec<String>> {
    let mut machines: Vec<String> = BoxRecord::query()
        .filter(BoxRecord::user_id.ne(user.id))
        .get()
        .await?
        .into_iter()
        .filter(|record| !record.audience().admits_others())
        .map(|record| record.machine)
        .collect();
    machines.extend(
        Archive::query()
            .filter(Archive::user_id.ne(user.id) & Archive::launcher_alone.eq(true))
            .pluck(Archive::machine)
            .await?,
    );

    Ok(machines)
}

/// What is in store for each Box the person may see, from the same `decide` a run asks, with
/// what the last run read. When Sandcastle does not answer, the second value says so.
async fn outlooks(rules: &Rules, readable: &mut Readable<'_>) -> laravel::Result<(Vec<Value>, Option<String>)> {
    let records = BoxRecord::query().order_by(BoxRecord::machine.asc()).get().await?;
    if records.is_empty() {
        return Ok((Vec::new(), None));
    }
    let Ok(machines) = sc::machines().await else {
        return Ok((
            Vec::new(),
            Some("Sandcastle did not list the Boxes, so what happens next is unknown.".to_owned()),
        ));
    };
    let watches = BoxWatch::query().get().await?;
    let now = Timestamp::from(laravel::now());

    let mut boxes = Vec::new();
    for record in &records {
        let Some(machine) = machines.iter().find(|machine| machine.name == record.machine) else {
            continue;
        };
        if !readable.record(record).await {
            continue;
        }
        let running = machine.state == MachineState::Running;
        let watch = watches.iter().find(|watch| watch.machine == record.machine);
        let facts = Facts::of(record, watch, running);
        let outlook = decide(&facts, rules);
        let (action, due) = match &outlook {
            Outlook::Keep { .. } => ("keep", None),
            Outlook::Stop { due, .. } => ("stop", Some(*due)),
            Outlook::Delete { due, .. } => ("delete", Some(*due)),
        };
        boxes.push(json!({
            "machine": record.machine,
            "state": if running { "running" } else { "stopped" },
            "last_used": watch.and_then(|watch| watch.active_at).map(when),
            "action": action,
            "due": due.map(when),
            "is_due": outlook.due(now).is_some(),
            "why": outlook.why(),
            "needs_person": facts.gave_up.is_some() && action == "keep",
            "note": watch.and_then(|watch| watch.note.clone()),
        }));
    }

    Ok((boxes, None))
}
