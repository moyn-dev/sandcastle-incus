use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::actions::dockerfile_images::{self, Catalog};
use crate::actions::github::GitHubSource;
use crate::actions::jobs;
use crate::actions::launch::LaunchTarget;
use crate::http::handlers::launch::target_props;
use crate::models::{BoxId, BoxRecord, JobKind, JobLine, JobPhase, KitchenPolicy, User};

/// The newest lines of a job's log that the page shows.
const LINES: u64 = 3000;

/// A job: its state, its log by phase and, for the launcher of a launch while the pairing link
/// is valid, the ways into the Box.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
) -> laravel::Result<Page> {
    let job = jobs::visible(GitHubSource::Session(&session), &user, id).await?;

    let starter = User::find(job.user_id).await?.map(|user| user.login);
    let record = BoxRecord::first_where(BoxRecord::machine.eq(&job.machine)).await?;
    let target = match &record {
        Some(record) => target_props(&record.target()?),
        // The record is gone: the job names the repository, or nothing for a Box for a link.
        None => match job.repository()? {
            Some(repository) => target_props(&LaunchTarget::from_words(repository, "repo", None)?.into()),
            None => {
                json!({ "label": job.machine, "noun": "link", "path": "/links", "github_url": "/links", "link": true })
            }
        },
    };
    let image = {
        let record = record.filter(|record| job.kind == JobKind::Launch && record.dockerfile_alias.is_some());
        let admin = user.can(KitchenPolicy::administer, ()).await?;
        inertia::lazy(async move || -> laravel::Result<Option<Value>> {
            Ok(match record {
                Some(record) => Some(image_state(&record, admin).await?),
                None => None,
            })
        })
        .deferred()
    };
    let links = jobs::starters_links(&user, &job).await?;

    let phases = JobPhase::query()
        .filter(JobPhase::job_id.eq(job.id))
        .order_by(JobPhase::id.asc())
        .get()
        .await?;
    let mut lines = JobLine::query()
        .filter(JobLine::job_id.eq(job.id))
        .order_by(JobLine::id.desc())
        .limit(LINES)
        .get()
        .await?;
    lines.reverse();

    let now = Timestamp::from(laravel::now());
    let seconds = |from: Timestamp, to: Option<Timestamp>| to.unwrap_or(now).as_second() - from.as_second();
    let lines_of = |phase: Option<u64>| -> Vec<&str> {
        lines
            .iter()
            .filter(|line| line.job_phase_id == phase)
            .map(|line| line.text.as_str())
            .collect()
    };
    let phases: Vec<Value> = phases
        .iter()
        .map(|phase| {
            json!({
                "id": phase.id,
                "number": phase.number,
                "name": phase.name,
                "outcome": phase.outcome,
                "seconds": phase.ended_at.map(|ended| seconds(phase.started_at, Some(ended))),
                "lines": lines_of(Some(phase.id)),
            })
        })
        .collect();

    Ok(inertia::render(
        "Jobs/Show",
        props! {
            job => json!({
                "id": job.id,
                "kind": job.kind,
                "state": job.state,
                "machine": job.machine,
                "box_id": job.box_id.map(BoxId),
                "login": starter,
                "started_at": job.started_at.map(|at| at.to_string()),
                "seconds": job.started_at.map(|started| seconds(started, job.ended_at)),
                "exit": job.exit,
                "failure": job.failure,
                "waits_for": job.waits_for,
            }),
            target => target,
            phases => phases,
            notes => lines_of(None),
            links => links.map(|links| links.shown()),
            image => image,
        },
    ))
}

/// The Dockerfile image a Box was created from (#472), what it was built from, and how it stands
/// beside its repository's newest build. Only for a Box whose record names one.
async fn image_state(record: &BoxRecord, admin: bool) -> laravel::Result<Value> {
    let alias = record.dockerfile_alias.clone().unwrap_or_default();
    let fingerprint = record.dockerfile_fingerprint.clone().unwrap_or_default();
    let rebuild = record
        .target()?
        .repository()
        .filter(|_| admin)
        .map(|repository| format!("/{repository}/image/rebuilds"));
    let catalog = match Catalog::read().await {
        Ok(catalog) => catalog,
        Err(error) => {
            return Ok(json!({
                "alias": alias,
                "fingerprint": fingerprint,
                "commit": null,
                "current": null,
                "drift": dockerfile_images::Drift::Unknown,
                "error": format!("The Kitchen could not read the Launch Project's images: {error}"),
                "rebuild_path": rebuild,
            }));
        }
    };
    let built = catalog.built(&fingerprint);
    let current = built.as_ref().and_then(|built| catalog.current(&built.repository));

    Ok(json!({
        "alias": alias,
        "fingerprint": fingerprint,
        "commit": built.map(|built| built.commit),
        "current": current.as_ref().map(|current| json!({
            "alias": current.alias,
            "fingerprint": current.fingerprint,
            "commit": current.commit,
        })),
        "drift": dockerfile_images::drift(&alias, &fingerprint, current.as_ref()),
        "error": null,
        "rebuild_path": rebuild,
    }))
}
