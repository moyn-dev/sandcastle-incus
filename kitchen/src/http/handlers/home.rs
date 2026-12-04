use laravel::auth::Auth;
use laravel::config::Section;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::sc::{self, Machine, MachineState};
use crate::actions::{archives, github};
use crate::config::github::GitHub;
use crate::http::handlers::archives::summary;
use crate::http::handlers::launch::{job_summary, target_props};
use crate::models::{BoxRecord, Job, User};

/// The home page, and where a guest is sent to sign in. A signed-in person sees their Boxes.
#[laravel::auth::page(login)]
pub async fn show(auth: Auth<User>, session: Session, github: Section<GitHub>) -> laravel::Result<Page> {
    let (boxes, sandcastle_error, deleted) = match auth.user().await? {
        Some(user) => {
            let (boxes, error) = boxes_of(&user).await?;
            (Some(boxes), error, Some(deleted_boxes(&session, &user).await?))
        }
        None => (None, None, None),
    };

    Ok(inertia::render(
        "Home",
        props! {
            version => crate::build::VERSION,
            org => github.org.clone(),
            simulated => github.simulate_token.is_some(),
            boxes => boxes,
            sandcastle_error => sandcastle_error,
            deleted => deleted,
        },
    ))
}

/// The person's Boxes, newest launch first, each with what Sandcastle says of its Machine and
/// with its newest job. When Sandcastle does not answer, the states are unknown and the second
/// value says so.
async fn boxes_of(user: &User) -> laravel::Result<(Vec<Value>, Option<String>)> {
    let records = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(user.id))
        .order_by(BoxRecord::launched_at.desc())
        .get()
        .await?;
    if records.is_empty() {
        return Ok((Vec::new(), None));
    }

    let (machines, error) = match sc::machines().await {
        Ok(machines) => (Some(machines), None),
        Err(_) => (
            None,
            Some("Sandcastle did not answer, so the states of the Boxes are unknown.".to_owned()),
        ),
    };
    let names: Vec<&str> = records.iter().map(|record| record.machine.as_str()).collect();
    let jobs = Job::query()
        .filter(Job::machine.is_in(names))
        .order_by(Job::id.desc())
        .get()
        .await?;

    let mut boxes = Vec::new();
    for record in &records {
        let job = jobs.iter().find(|job| job.machine == record.machine);
        boxes.push(json!({
            "machine": record.machine,
            "target": target_props(&record.target()?),
            "title": record.title,
            "state": state(machines.as_deref(), &record.machine),
            "launched_at": record.launched_at.to_string(),
            "last_launch": record.last_launch,
            "work": record.work,
            "job": job.map(job_summary),
        }));
    }

    Ok((boxes, error))
}

fn state(machines: Option<&[Machine]>, name: &str) -> &'static str {
    let Some(machines) = machines else {
        return "unknown";
    };
    match machines.iter().find(|machine| machine.name == name) {
        Some(machine) if machine.state == MachineState::Running => "running",
        Some(_) => "stopped",
        None => "absent",
    }
}

/// The deleted Boxes whose archives the person may read: their own, and, while the Kitchen holds
/// their GitHub token, those of repositories they can read. Without a token the home page does
/// not send them through GitHub; another page that needs it does.
async fn deleted_boxes(session: &Session, user: &User) -> laravel::Result<Vec<Value>> {
    let token = github::token(session, user).ok();
    let mut readable: Vec<(String, bool)> = Vec::new();
    let mut shown = Vec::new();
    for archive in archives::deleted().await? {
        let visible = if archive.user_id == user.id {
            true
        } else if let Some(token) = &token {
            let repository = archive.repository()?;
            let key = repository.to_string().to_lowercase();
            match readable.iter().find(|(name, _)| *name == key) {
                Some((_, can)) => *can,
                None => {
                    let can = github::can_read(token, &repository).await?;
                    readable.push((key, can));
                    can
                }
            }
        } else {
            false
        };
        if visible {
            shown.push(summary(&archive).await?);
        }
    }

    Ok(shown)
}
