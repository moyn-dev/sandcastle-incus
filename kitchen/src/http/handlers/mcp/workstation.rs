//! A Workstation's agents on `POST /mcp` (ADR-0009, decision 18). The gate runs before any tool
//! code: a `box` names a record of the Workstation's person that resolves to this Workstation, or
//! the answer is one sentence, whatever the reason, so it does not tell whether the Box exists.
//! Tools over several Boxes start from this Workstation's Boxes and never filter afterwards.
//! Nothing here hands the caller to the person's tool path.

use laravel::errors::Status;
use serde_json::{Value, json};

use super::sessions::{self, ArchiveRef, Gone, Subject};
use super::{McpTool, boxes, boxes_tool, redact_fields};
use crate::actions::agent_sessions::explorer::Visible;
use crate::actions::box_changes::tools::{self, Scope};
use crate::actions::box_list::{self, BoxRow, States, View};
use crate::actions::github::GitHubSource;
use crate::actions::visibility::Viewer;
use crate::actions::workstation_links::Owned;
use crate::actions::workstations::Access;
use crate::actions::{archives, attention, threads};
use crate::config::herdr::Herdr;
use crate::http::handlers::box_list::Listing;
use crate::http::handlers::{cli_jobs, cli_links, stats_session_exports};
use crate::models::{Archive, BoxId, BoxRecord, Job, JobKind, User, Workstation};

/// Why a Workstation's MCP access gets no answer. Another person's Box, another Workstation's,
/// one launched by someone else and one that does not exist all read the same.
#[derive(Debug, thiserror::Error, Status)]
pub enum NotYours {
    #[error("No Box `{0}` of yours.")]
    #[status(404)]
    Box(String),
    #[error("No job {0} of yours.")]
    #[status(404)]
    Job(u64),
    #[error(
        "A Workstation's MCP access never uses {0}: deleting a Box, making a pairing link and previewing a link are done in the Kitchen."
    )]
    #[status(403)]
    Never(&'static str),
    #[error(
        "This Workstation's access is read-only, so its MCP access reads and stops Boxes and cannot use {0}: a thread the Kitchen starts would run at the Box's own mode."
    )]
    #[status(403)]
    ReadOnly(&'static str),
}

/// A link to an X post or an article has no repository, so the person's rules cannot give its
/// Box to a Workstation (ADR-0009, decision 19).
pub const LINK_LAUNCH: &str = "A Workstation's MCP access launches a GitHub repository, issue or pull request only. A link to an X post or an article has no repository the person's rules could give to this Workstation, so the person launches it in the Kitchen.";

/// Whether a Workstation at `access` may use `tool` at all. One match over every tool: a new
/// tool does not compile until it says.
pub(super) fn allows(tool: McpTool, access: Access) -> bool {
    match tool {
        McpTool::Whoami
        | McpTool::ListBoxes
        | McpTool::BoxStatus
        | McpTool::BoxStats
        | McpTool::BoxChanges
        | McpTool::BoxHistory
        | McpTool::ToolVersions
        | McpTool::JobLog
        | McpTool::StopBox
        | McpTool::ListSessions
        | McpTool::ReadSession
        | McpTool::SearchSessions
        | McpTool::SessionPrompts
        | McpTool::SessionExport
        | McpTool::ListThreads
        | McpTool::ShowThread
        | McpTool::Attention => true,
        McpTool::StartThread | McpTool::Send | McpTool::HandoffThread | McpTool::LaunchBox => access.operates(),
        McpTool::PairLink | McpTool::DeleteBox | McpTool::PreviewLink => false,
    }
}

/// A refusal that holds before the arguments are checked: a tool the Workstation may not use, or
/// an input that names a Workstation or other people's Boxes, which is refused, not ignored.
pub(super) fn refused_before_arguments(
    tool: McpTool,
    workstation: &Workstation,
    args: &Value,
) -> Option<laravel::Error> {
    if !allows(tool, workstation.access) {
        return Some(
            match tool {
                McpTool::PairLink | McpTool::DeleteBox | McpTool::PreviewLink => NotYours::Never(tool.name()),
                _ => NotYours::ReadOnly(tool.name()),
            }
            .into(),
        );
    }
    let refused = match tool {
        McpTool::LaunchBox
            if args["target"]
                .as_str()
                .is_some_and(|typed| !cli_links::is_a_target(typed)) =>
        {
            LINK_LAUNCH
        }
        McpTool::LaunchBox if args.get("link_to").is_some() => {
            "A Workstation's MCP access takes no link_to: a Box it launches is always this Workstation's."
        }
        McpTool::ToolVersions if args.get("boxes").is_some() => {
            "A Workstation's MCP access takes no boxes: tool_versions covers this Workstation's Boxes."
        }
        McpTool::ListBoxes
            if args["view"]
                .as_str()
                .is_some_and(|view| !matches!(view, "mine" | "active")) =>
        {
            "A Workstation's MCP access lists its own Boxes alone: view is mine or active."
        }
        _ => return None,
    };

    Some(laravel::abort_with(422, refused))
}

pub(super) async fn call(
    user: &User,
    workstation: &Workstation,
    tool: McpTool,
    args: &Value,
) -> laravel::Result<Value> {
    if let Some(refused) = refused_before_arguments(tool, workstation, args) {
        return Err(refused);
    }
    let typed = args["box"].as_str().unwrap_or_default();
    let mut answer = match tool {
        McpTool::Whoami => json!({
            "workstation": workstation.workstation_id(),
            "name": workstation.name,
            "access": workstation.access,
            "login": user.login,
        }),
        McpTool::ListBoxes => list_boxes(user, workstation, args).await?,
        McpTool::BoxStatus | McpTool::BoxStats | McpTool::BoxChanges | McpTool::BoxHistory => {
            let record = own_box(workstation, typed).await?;
            return boxes_tool(user, tool, &named(args, &record)).await;
        }
        McpTool::StopBox => boxes::stop_box(user, &own_box(workstation, typed).await?).await?,
        McpTool::ListSessions | McpTool::ReadSession | McpTool::SessionPrompts => {
            let subject = own_subject(workstation, typed).await?;
            let gone = Gone::Refused(typed);
            match tool {
                McpTool::ListSessions => sessions::list(user, subject, gone).await?,
                McpTool::ReadSession => sessions::read(user, subject, args, gone).await?,
                _ => sessions::prompts(user, subject, args, gone).await?,
            }
        }
        McpTool::SearchSessions => {
            let mut visible = Visible::of_boxes(&own_boxes(workstation).await?).await?;
            sessions::search(&mut visible, args).await?
        }
        McpTool::SessionExport => {
            let mut visible = Visible::of_boxes(&own_boxes(workstation).await?).await?;
            let filters = sessions::filters_of(args)?;
            sessions::export_answer(&stats_session_exports::jsonl_lines_from(&mut visible, &filters).await?)
        }
        McpTool::Attention => return attention::waiting_among(user, own_boxes(workstation).await?).await,
        McpTool::ToolVersions => {
            let mut viewer = Viewer::new(GitHubSource::Mcp, user);
            let seen = own_rows(&mut viewer, workstation).await?;
            json!(tools::overview_of(&mut viewer, seen, Scope::Mine).await?)
        }
        McpTool::JobLog => {
            let id = args["job"].as_u64().ok_or_else(|| laravel::abort(422))?;
            let job = own_job(workstation, id).await?;
            cli_jobs::log_without_pairing_links(&job, args["after"].as_u64().unwrap_or_default()).await?
        }
        McpTool::ListThreads | McpTool::ShowThread | McpTool::StartThread | McpTool::Send | McpTool::HandoffThread => {
            let record = own_box(workstation, typed).await?;
            return threads::call(&record, tool.name(), &named(args, &record)).await;
        }
        McpTool::LaunchBox => boxes::launch_for_workstation(user, workstation, args).await?,
        McpTool::PairLink | McpTool::DeleteBox | McpTool::PreviewLink => {
            return Err(NotYours::Never(tool.name()).into());
        }
    };
    redact_fields(&mut answer);

    Ok(answer)
}

/// The arguments with `box` as the record's machine name, which the inner tools read.
fn named(args: &Value, record: &BoxRecord) -> Value {
    let mut args = args.clone();
    args["box"] = json!(record.machine);
    args
}

/// Whether a record is this Workstation's: its person's, and resolved to it now (decision 7).
fn resolves_here(owned: &Owned, workstation: &Workstation, record: &BoxRecord) -> bool {
    record.user_id == workstation.user_id && owned.resolve(record).is_some_and(|own| own.id == workstation.id)
}

/// The record `typed` names (the Machine's name, which wins, else `B-<n>`) when it resolves to
/// this Workstation; anything else is [`NotYours::Box`].
pub(super) async fn own_box(workstation: &Workstation, typed: &str) -> laravel::Result<BoxRecord> {
    let record = match BoxRecord::first_where(BoxRecord::machine.eq(typed)).await? {
        Some(record) => Some(record),
        None => match typed.parse::<BoxId>() {
            Ok(BoxId(id)) => BoxRecord::find(id).await?,
            Err(()) => None,
        },
    };
    let owned = Owned::of(workstation.user_id).await?;

    record
        .filter(|record| resolves_here(&owned, workstation, record))
        .ok_or_else(|| NotYours::Box(typed.to_owned()).into())
}

/// What the session tools read: a Box of this Workstation, or `A-<n>` when it is the current
/// capture of one (not deleted, not set aside). A deleted archive or an earlier lifetime is not.
async fn own_subject(workstation: &Workstation, typed: &str) -> laravel::Result<Subject> {
    let by_machine = BoxRecord::query().filter(BoxRecord::machine.eq(typed)).exists().await?;
    let Ok(ArchiveRef(id)) = typed.parse::<ArchiveRef>() else {
        return Ok(Subject::Live(own_box(workstation, typed).await?));
    };
    if by_machine {
        return Ok(Subject::Live(own_box(workstation, typed).await?));
    }
    let not_yours = || laravel::Error::from(NotYours::Box(typed.to_owned()));
    let archive = Archive::find(id)
        .await?
        .filter(|archive| archive.deleted_at.is_none() && archive.unreadable.is_none())
        .ok_or_else(not_yours)?;
    let record = match archive.box_id {
        Some(box_id) => BoxRecord::find(box_id).await?,
        None => None,
    }
    .ok_or_else(not_yours)?;
    let owned = Owned::of(workstation.user_id).await?;
    let current = archives::capture_of(&record)
        .await?
        .is_some_and(|capture| capture.id == archive.id);
    if !current || !resolves_here(&owned, workstation, &record) {
        return Err(not_yours());
    }

    Ok(Subject::Archived(archive))
}

/// This Workstation's Boxes, newest launch first.
pub(super) async fn own_boxes(workstation: &Workstation) -> laravel::Result<Vec<BoxRecord>> {
    let owned = Owned::of(workstation.user_id).await?;
    let records = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(workstation.user_id))
        .order_by(BoxRecord::launched_at.desc())
        .get()
        .await?;

    Ok(records
        .into_iter()
        .filter(|record| resolves_here(&owned, workstation, record))
        .collect())
}

/// This Workstation's Boxes as the person's own list sees them.
async fn own_rows(
    viewer: &mut Viewer<'_>,
    workstation: &Workstation,
) -> laravel::Result<Vec<(BoxRecord, crate::actions::boxes::Access)>> {
    let own: Vec<u64> = own_boxes(workstation).await?.iter().map(|record| record.id).collect();
    let seen = box_list::seen(viewer, View::Mine).await?;

    Ok(seen
        .into_iter()
        .filter(|(record, _)| own.contains(&record.id))
        .collect())
}

async fn list_boxes(user: &User, workstation: &Workstation, args: &Value) -> laravel::Result<Value> {
    let view = match args["view"].as_str() {
        Some("active") => View::Active,
        _ => View::Mine,
    };
    let herdr = laravel::config().section::<Herdr>().links;
    let mut viewer = Viewer::new(GitHubSource::Mcp, user);
    let seen = own_rows(&mut viewer, workstation).await?;
    let (mut boxes, sandcastle_error) = box_list::rows(&mut viewer, seen, herdr, true, States::Asked).await?;
    if view == View::Active {
        boxes.retain(BoxRow::active);
    }

    Ok(json!(Listing {
        view,
        boxes,
        archives: Vec::new(),
        sandcastle_error,
        github_error: viewer.github_error(),
    }))
}

/// A launch, stop or delete job of one of this Workstation's Boxes, by the job's `box_id`. A build,
/// rebuild or bake belongs to no Box, and a Keep belongs to a Link Box, which no Workstation's
/// list holds (ADR-0008, decision 4).
async fn own_job(workstation: &Workstation, id: u64) -> laravel::Result<Job> {
    let not_yours = || laravel::Error::from(NotYours::Job(id));
    let job = Job::find(id).await?.ok_or_else(not_yours)?;
    let of_a_box = match job.kind {
        JobKind::Launch | JobKind::Stop | JobKind::Delete => true,
        JobKind::Bake | JobKind::Rebuild | JobKind::Build | JobKind::Keep => false,
    };
    let record = match job.box_id {
        Some(box_id) if of_a_box => BoxRecord::find(box_id).await?,
        _ => None,
    }
    .ok_or_else(not_yours)?;
    let owned = Owned::of(workstation.user_id).await?;
    if !resolves_here(&owned, workstation, &record) {
        return Err(not_yours());
    }

    Ok(job)
}
