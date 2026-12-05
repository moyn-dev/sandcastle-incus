use laravel::auth::Authenticated;
use laravel::auth::social::Token;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::actions::cleanup::{self, Facts, Outlook, Rules, decide};
use crate::actions::github::{self, Repository};
use crate::actions::sc::{self, MachineState};
use crate::config::cleanup::Cleanup;
use crate::models::{BoxRecord, BoxWatch, CleanupMode, CleanupNote, CleanupRun, KitchenPolicy, User};

/// The runs the page shows.
const RUNS: u64 = 20;

/// Cleanup's page: its mode and rules, its recent runs, and what is in store for each Box.
/// Everyone signed in reads it. A Box of a repository the person cannot read is not named.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    config: laravel::config::Section<Cleanup>,
) -> laravel::Result<Page> {
    let mode = cleanup::mode().await?;
    let setting = cleanup::mode_setting().await?;
    let set_by = match setting.as_ref().and_then(|setting| setting.user_id) {
        Some(id) => User::find(id).await?.map(|user| user.login),
        None => None,
    };
    let token = github::token(&session, &user).ok();
    let mut readable = Readable::new(&user, token.as_ref());

    let (rules, rules_error) = match Rules::from_config() {
        Ok(rules) => (Some(rules), None),
        Err(error) => (None, Some(error.to_string())),
    };
    let (boxes, sandcastle_error) = match (mode, &rules) {
        (CleanupMode::Off, _) | (_, None) => (Vec::new(), None),
        (_, Some(rules)) => outlooks(rules, &mut readable).await?,
    };

    Ok(inertia::render(
        "Cleanup/Show",
        props! {
            mode => mode,
            mode_set_by => set_by,
            mode_set_at => setting.map(|setting| setting.updated_at.to_string()),
            can_administer => user.can(KitchenPolicy::administer, ()).await?,
            rules => json!({
                "idle_days": config.idle_days,
                "stopped_days": config.stopped_days,
                "closed_days": config.closed_days,
                "every_hours": config.every_hours,
                "error": rules_error,
            }),
            running => cleanup::running().await?.is_some(),
            runs => runs(&mut readable).await?,
            boxes => boxes,
            sandcastle_error => sandcastle_error,
        },
    ))
}

/// Which Boxes a person may see named: their own, and with a token those of the repositories
/// GitHub says they can read, asked once a repository. A GitHub that does not answer hides the
/// others' and fails nothing.
struct Readable<'a> {
    user: &'a User,
    token: Option<&'a Token>,
    answers: Vec<(String, bool)>,
}

impl<'a> Readable<'a> {
    fn new(user: &'a User, token: Option<&'a Token>) -> Self {
        Self {
            user,
            token,
            answers: Vec::new(),
        }
    }

    async fn repository(&mut self, repository: &Repository) -> bool {
        let Some(token) = self.token else {
            return false;
        };
        let key = repository.to_string().to_lowercase();
        if let Some((_, can)) = self.answers.iter().find(|(name, _)| *name == key) {
            return *can;
        }
        let can = github::can_read(token, repository).await.unwrap_or(false);
        self.answers.push((key, can));

        can
    }

    async fn record(&mut self, record: &BoxRecord) -> bool {
        if record.user_id == self.user.id {
            return true;
        }
        match record.target() {
            Ok(target) => self.repository(&target.repository).await,
            Err(_) => false,
        }
    }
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
        .filter(BoxRecord::user_id.eq(readable.user.id))
        .get()
        .await?
        .into_iter()
        .map(|record| record.machine)
        .collect();

    let mut shown = Vec::new();
    for run in &runs {
        let mut lines = Vec::new();
        for note in notes.iter().filter(|note| note.cleanup_run_id == run.id) {
            let visible = own.contains(&note.machine)
                || match note.repository() {
                    Ok(repository) => readable.repository(&repository).await,
                    Err(_) => false,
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
            "started_at": cleanup::when(run.started_at),
            "notes": lines,
        }));
    }

    Ok(shown)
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
            "last_used": watch.and_then(|watch| watch.active_at).map(cleanup::when),
            "action": action,
            "due": due.map(cleanup::when),
            "is_due": outlook.due(now).is_some(),
            "why": outlook.why(),
            "needs_person": facts.gave_up.is_some() && action == "keep",
            "note": watch.and_then(|watch| watch.note.clone()),
        }));
    }

    Ok((boxes, None))
}
