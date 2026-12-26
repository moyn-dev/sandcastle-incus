use std::time::Duration;

use laravel::prelude::*;
use serde_json::{Value, json};

use super::sessions::newest_deleted;
use crate::actions::agent_sessions::context::{self, SessionContext};
use crate::actions::archives;
use crate::actions::box_changes::{self, tools};
use crate::actions::box_list::{self, View};
use crate::actions::box_stats::Range;
use crate::actions::boxes::launchers_box;
use crate::actions::delete::{self, Started};
use crate::actions::github::{GitHubSource, GitHubTokenNeeded};
use crate::actions::stats_view;
use crate::actions::visibility::Viewer;
use crate::actions::{jobs, launch, pairing, reach, stop, workstation_launch, workstations};
use crate::config::github::GitHub;
use crate::config::herdr::Herdr;
use crate::http::handlers::{box_list::listing, cli_jobs, cli_launches, cli_links, cli_me};
use crate::models::{Archive, BoxId, BoxRecord, JobState, User, Workstation};

const SOURCE: GitHubSource<'static> = GitHubSource::Mcp;

pub(super) async fn call(user: &User, name: &str, args: &Value) -> laravel::Result<Value> {
    let machine = args["box"].as_str().unwrap_or_default();
    let herdr = laravel::config().section::<Herdr>().links;
    match name {
        "whoami" => cli_me::status(user, SOURCE).await,
        "list_boxes" => {
            let view = View::of(args["view"].as_str());
            Ok(json!(listing(SOURCE, user, view, herdr, true).await?))
        }
        "box_status" => {
            let mut viewer = Viewer::new(SOURCE, user);
            let mut shown = box_list::shown(&mut viewer, machine, herdr).await?;
            shown.pairing = None;
            Ok(json!(shown))
        }
        "box_stats" => {
            let range = Range::named(args["range"].as_str());
            // A deleted Box has no record, so its ID names its archive.
            let archive = match machine.parse::<BoxId>() {
                Ok(BoxId(id)) => newest_deleted(Archive::query().filter(Archive::box_id.eq(id))).await?,
                Err(()) => None,
            };
            let subject = match &archive {
                Some(archive) => stats_view::find(SOURCE, user, &archive.machine, Some(archive.id)).await?,
                None => stats_view::find(SOURCE, user, machine, None).await?,
            };
            let stats = stats_view::stats_of(&subject, range).await?;
            Ok(json!({
                "machine": subject.machine,
                "box_id": subject.id(),
                "state": subject.state,
                "range": range.as_str(),
                "stats": stats,
                "sessions": session_contexts(&subject).await?,
            }))
        }
        "box_changes" => {
            let record = Viewer::new(SOURCE, user).find_box(machine).await?;
            Ok(json!(box_changes::preview(&record).await?))
        }
        "box_history" => {
            let record = Viewer::new(SOURCE, user).find_box(machine).await?;
            Ok(json!(box_changes::history::history(&record).await?))
        }
        "tool_versions" => {
            let scope = tools::Scope::of(args["boxes"].as_str());
            Ok(json!(tools::overview(&mut Viewer::new(SOURCE, user), scope).await?))
        }
        "launch_box" => launch(user, args).await,
        "preview_link" => {
            let (status, answer) = cli_links::preview(user, SOURCE, args["url"].as_str().unwrap_or_default()).await?;
            answered(status, answer)
        }
        "job_log" => {
            let id = args["job"].as_u64().ok_or_else(|| laravel::abort(422))?;
            let job = jobs::visible(SOURCE, user, id).await?;
            cli_jobs::log_without_pairing_links(&job, args["after"].as_u64().unwrap_or_default()).await
        }
        "pair_link" => {
            let record = reach::find_box(SOURCE, user, machine).await?;
            let open_url = format!(
                "{}/boxes/{}/t3/open",
                laravel::config().app.url.trim_end_matches('/'),
                record.machine
            );
            let links = pairing::ask(record, user)
                .await?
                .map_err(|refusal| laravel::abort_with(409, refusal.message(machine)))?;
            Ok(json!({
                "pairing_url": links.pairing_url,
                "app_link": links.app_link,
                "minutes_left": links.minutes_left(),
                "open_url": open_url,
            }))
        }
        "stop_box" | "delete_box" => {
            let record = launchers_box(SOURCE, user, machine).await?;
            if name == "stop_box" {
                return stop_box(user, &record).await;
            }
            if args["confirm"].as_str() != Some(record.machine.as_str()) {
                return Err(laravel::abort_with(422, "Confirm deletion with the exact Box name."));
            }
            let job = match delete::start(user, &record).await? {
                Started::Deleting(job) => job,
                Started::Busy(job) => {
                    return Err(laravel::abort_with(409, format!("Job {} is still running.", job.id)));
                }
            };
            Ok(json!({"job":job.id, "kind":job.kind, "machine":job.machine}))
        }
        _ => Err(laravel::abort(404)),
    }
}

/// Stops the launcher's own Box, as a job.
pub(super) async fn stop_box(user: &User, record: &BoxRecord) -> laravel::Result<Value> {
    let job = stop::start(user, record)
        .await?
        .map_err(|job| laravel::abort_with(409, format!("Job {} is still running.", job.id)))?;
    Ok(json!({"job":job.id, "kind":job.kind, "machine":job.machine}))
}

/// The answer of a CLI handler as a tool's: its body, or its error.
fn answered(status: StatusCode, answer: Value) -> laravel::Result<Value> {
    if status == StatusCode::PRECONDITION_REQUIRED {
        return Err(GitHubTokenNeeded.into());
    }
    if !status.is_success() {
        return Err(laravel::abort_with(
            status,
            answer["error"].as_str().unwrap_or("Refused."),
        ));
    }

    Ok(answer)
}

/// Each session's context and cost per turn (#524), from the index of the Box's capture or, for a
/// deleted Box, of the archive its statistics are read through.
async fn session_contexts(subject: &stats_view::Subject) -> laravel::Result<Vec<SessionContext>> {
    let archive = match (subject.archive, subject.box_id) {
        (Some(id), _) => Archive::find(id).await?,
        (None, Some(id)) => match BoxRecord::find(id).await? {
            Some(record) => archives::capture_of(&record).await?,
            None => None,
        },
        (None, None) => None,
    };

    match archive {
        Some(archive) => context::of_archive(&archive).await,
        None => Ok(Vec::new()),
    }
}

async fn launch(user: &User, args: &Value) -> laravel::Result<Value> {
    let typed = args["target"].as_str().unwrap_or_default();
    let config = laravel::config();
    let github = config.section::<GitHub>();
    let thread = launch::FirstThread::given(args["message"].as_str(), args["title"].as_str(), args["model"].as_str());
    let more = args["new"] == true
        || ["request_id", "title", "model", "link_to"]
            .iter()
            .any(|field| args[*field].as_str().is_some_and(|given| !given.trim().is_empty()));
    let (status, answer) = match cli_links::launch(user, typed, args["message"].as_str(), more).await? {
        Some(answered) => answered,
        None => {
            let which = launch::Which::parse(None, args["new"] == true, args["request_id"].as_str())
                .map_err(|invalid| laravel::abort_with(422, invalid.to_string()))?;
            let link = match args["link_to"].as_str() {
                Some(typed) => Some(
                    workstations::typed(user.id, typed)
                        .await?
                        .ok_or_else(|| laravel::abort_with(422, format!("link_to: {}", workstations::NOT_YOURS)))?,
                ),
                None => None,
            };
            cli_launches::launch(user, SOURCE, typed, thread, &which, link, github).await?
        }
    };
    launched(user, args, status, answer).await
}

/// `launch_box` for a Workstation's agents (ADR-0009, decision 19): no `link_to`, and the
/// Workstation's own checks in place of the person's choice.
pub(super) async fn launch_for_workstation(
    user: &User,
    workstation: &Workstation,
    args: &Value,
) -> laravel::Result<Value> {
    let typed = args["target"].as_str().unwrap_or_default();
    let config = laravel::config();
    let github = config.section::<GitHub>();
    let thread = launch::FirstThread::given(args["message"].as_str(), args["title"].as_str(), args["model"].as_str());
    let which = launch::Which::parse(None, args["new"] == true, args["request_id"].as_str())
        .map_err(|invalid| laravel::abort_with(422, invalid.to_string()))?;
    let (status, answer) = match cli_launches::target_of(typed, github) {
        Ok(target) => {
            cli_launches::answered(workstation_launch::launch(user, workstation, target, thread, &which).await?)?
        }
        Err(refused) => refused,
    };
    launched(user, args, status, answer).await
}

/// The answer to `launch_box`, after waiting for the job when `wait` asks.
async fn launched(user: &User, args: &Value, status: StatusCode, answer: Value) -> laravel::Result<Value> {
    let mut answer = answered(status, answer)?;
    if args["wait"] == true
        && let Some(id) = answer["job"].as_u64()
    {
        // A slow Launch continues on the queue. Return its job id so job_log can follow it.
        tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                let job = jobs::visible(SOURCE, user, id).await?;
                if !job.state.is_unfinished() {
                    answer["state"] = if job.state == JobState::Done {
                        json!("ready")
                    } else {
                        json!("failed")
                    };
                    answer["failure"] = json!(job.failure);
                    return Ok::<(), laravel::Error>(());
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        })
        .await
        .unwrap_or(Ok(()))?;
    }
    Ok(answer)
}
