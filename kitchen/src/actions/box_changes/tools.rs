//! Which version of each tool and skill pack the Boxes have, the newest release and the Box
//! image's, and the models T3 says wait for a newer agent CLI (#576): one read for the Tools page,
//! `sc kitchen tools` and MCP's `tool_versions`. It reads only the database and the caches the
//! background fills (the Boxes' kept states, the upstream refresh, the Box image's builds, the kept
//! `sc ls`): no Box, no `sc`, and for [`Scope::Mine`] no GitHub. [`Scope::Others`] lists the
//! Dashboard's Others view beside the person's own, which asks GitHub live as that view does.

use laravel::time::Timestamp;
use serde::Serialize;

use super::failed::FailedUpdate;
use super::latest::{self, Newest};
use super::preview;
use super::sources::{self, Lookup, Plugin, SkillSet, Tool};
use super::state::{self, BoxState, Harness, WaitingProvider};
use super::upstream::{self, DateKind, Health, Known};
use super::{Knowledge, knowledge};
use crate::actions::box_images::{self, BoxImage};
use crate::actions::box_list::{self, BoxRow, States, View};
use crate::actions::boxes::Access;
use crate::actions::sc;
use crate::actions::t3_version::{self, Version, Versions};
use crate::actions::visibility::Viewer;
use crate::models::{BoxRecord, LaunchChange};

/// Whose Boxes are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// The person's own Boxes: no GitHub is asked.
    Mine,
    /// The person's own and the others' Boxes the Dashboard's Others view lists.
    Others,
}

impl Scope {
    /// `others` is [`Scope::Others`]; anything else, or nothing, the person's own.
    pub fn of(word: Option<&str>) -> Self {
        match word {
            Some("others") => Self::Others,
            _ => Self::Mine,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Overview {
    pub scope: Scope,
    /// Every tool of `box/mise.toml`, then every skill pack of `box/plugins.toml`, in that order.
    pub tools: Vec<ToolRow>,
    /// The Boxes shown: the person's own, then with `Others` the others', each in the Dashboard's order, each with a cell per entry of `tools`, in its order.
    pub boxes: Vec<BoxTools>,
    /// Every model a shown Box's T3 says waits for a newer agent CLI.
    pub waiting: Vec<Waiting>,
    /// The tools each shown Box's newest Launch tried to move and that stayed at their old version.
    pub failed_updates: Vec<Failed>,
    /// The Box image a new Box is created from.
    pub image: BoxImage,
    /// Each build of the Box image and of the shown Boxes' Repository images, with what moved (#576, part 4).
    pub image_history: super::images::ImageHistory,
    /// When the release lookups last ran, as the relaunch preview says it.
    pub upstream: Health,
    /// Every lookup whose last ask failed, each named by its source.
    pub failures: Vec<LookupState>,
    /// When `sc ls` last answered: the Boxes' running or stopped states are as of then.
    pub states_as_of: Option<Timestamp>,
    pub sandcastle_error: Option<String>,
    /// Others' Boxes in repositories GitHub did not answer for are not shown.
    pub github_error: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Tool,
    /// A plugin or skill set of `plugins.toml`.
    Pack,
}

/// One tool or skill pack.
#[derive(Debug, Clone, Serialize)]
pub struct ToolRow {
    /// mise's name for a tool, `pack:<name>` for a pack: what a Box's cell names.
    pub key: String,
    pub kind: ToolKind,
    pub label: String,
    /// What `mise.toml` asks for (`latest`, Node's `24`); `None` for a pack.
    pub spec: Option<String>,
    pub newest: NewestRelease,
    /// Where the newest release is looked up, and how that went last.
    pub lookup: Option<LookupState>,
    /// The version the current Box image was built with.
    pub image: ImageVersion,
    /// Over the Boxes shown: the person's own, and under `Scope::Others` the others' too.
    pub counts: Counts,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct NewestRelease {
    /// The newest stable release, or a skill set's branch head (short).
    pub version: Option<String>,
    pub date: Option<String>,
    /// `released`: the publisher's date; `found`: when the Kitchen first found it listed.
    pub date_kind: Option<DateKind>,
    pub url: Option<String>,
    /// Why no release is known.
    pub unknown_why: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ImageVersion {
    pub version: Option<String>,
    /// Why `version` is `None`: `not recorded for this build`, `not in this build`, `not read yet`.
    pub note: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, Serialize, Default, PartialEq, Eq)]
pub struct Counts {
    /// Behind, from a current state.
    pub behind: usize,
    pub up_to_date: usize,
    /// Behind in the state a stopped, silent or unread Box last said.
    pub last_known_behind: usize,
    /// The newest is installed, but the running T3 still uses an older one: a T3 restart moves it.
    pub restart_t3: usize,
    /// The same in the state a stopped, silent or unread Box last said.
    pub last_known_restart_t3: usize,
    /// Not on the Box, and a relaunch would install it.
    pub not_installed: usize,
    /// The same in the state a stopped, silent or unread Box last said.
    pub last_known_not_installed: usize,
    /// A pack the Box or its repository turned off.
    pub off: usize,
    /// The Box never said, or no release or version is known to compare.
    pub unknown: usize,
    /// A pack for no agent CLI the Box has.
    pub absent: usize,
}

/// One Box: its Dashboard row (for its buttons and the relaunch sheet), how fresh its state is,
/// and a cell per tool.
#[derive(Debug, Serialize)]
pub struct BoxTools {
    #[serde(flatten)]
    pub row: BoxRow,
    /// `owner/name`.
    pub repository: String,
    /// How much is known of the Box's state, as the relaunch preview says it.
    pub known: Knowledge,
    /// Whether the person may reach the Box (its terminal, the relaunch); `reach` of the row.
    pub can_reach: bool,
    /// T3 as the Dashboard's relaunch sheet reads it: running, installed, update, agents.
    pub t3: Option<t3_version::Shown>,
    pub cells: Vec<Cell>,
    /// How many tools and packs are behind: a relaunch installs them.
    pub behind: usize,
    /// How many tools are installed at the newest but older in the running T3: a T3 restart moves them.
    pub restart_t3: usize,
    /// How many tools and packs are missing that a relaunch would install.
    pub not_installed: usize,
    /// What T3's caches say waits for a newer agent CLI. `None`: the Box's state is from before
    /// the Kitchen asked, or it never said.
    pub waiting_models: Option<Vec<WaitingProvider>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    UpToDate,
    /// Older than the newest release: a relaunch installs it.
    Behind,
    /// Installed at the newest (or no newest is known), but the running T3 still uses an older one.
    RestartT3,
    /// Not on the Box, though a relaunch would install it (a tool of the Box image, a pack the Box wants).
    NotInstalled,
    /// A pack the Box (`sc-skills off`) or its repository's `kitchen-setup.toml` turned off.
    Off,
    /// The Box's state does not say, or no release is known to compare it with.
    Unknown,
    /// A pack for none of the agent CLIs the Box has.
    Absent,
}

#[derive(Debug, Clone, Serialize)]
pub struct Cell {
    pub key: String,
    /// What the Box has: mise's version, a pack's versions per agent, a skill set's commits.
    pub version: Option<String>,
    pub status: Status,
    /// The older version the running T3 still uses: T3 itself, or the agent CLI it keeps.
    pub runs: Option<String>,
}

/// A tool a shown Box's newest Launch tried to move that stayed at its old version (#576, part 5).
#[derive(Debug, Clone, Serialize)]
pub struct Failed {
    pub box_id: String,
    pub machine: String,
    /// The tool's label, such as `Codex`; its mise name when the page lists no such tool.
    pub label: String,
    #[serde(flatten)]
    pub update: FailedUpdate,
    /// The Launch's job, whose log has the whole line.
    pub job: u64,
    pub ended_at: Timestamp,
}

/// A model a Box's T3 says waits for a newer agent CLI.
#[derive(Debug, Clone, Serialize)]
pub struct Waiting {
    pub box_id: String,
    pub machine: String,
    pub provider: String,
    pub slug: String,
    pub model: String,
    /// The CLI's version the model needs.
    pub needs: String,
    /// The version T3 found when it last checked.
    pub has: Option<String>,
    /// The version mise has installed now, which a T3 restart would pick up.
    pub installed: Option<String>,
    pub checked_at: Option<String>,
    /// Whether the installed version would do: T3 only has to start again or Refresh.
    pub installed_suffices: bool,
}

/// The overview for the person `viewer` is for. Reads no Box, no `sc`, and for `Mine` no GitHub.
pub async fn overview(viewer: &mut Viewer<'_>, scope: Scope) -> laravel::Result<Overview> {
    let mut seen = box_list::seen(viewer, View::Mine).await?;
    if scope == Scope::Others {
        seen.extend(box_list::seen(viewer, View::Others).await?);
    }
    overview_of(viewer, seen, scope).await
}

/// The [`overview`] of these Boxes alone, every count and the image history included.
pub async fn overview_of(
    viewer: &mut Viewer<'_>,
    seen: Vec<(BoxRecord, Access)>,
    scope: Scope,
) -> laravel::Result<Overview> {
    let kept = sc::kept().await?;
    let (rows, sandcastle_error) = box_list::rows(viewer, seen.clone(), false, false, States::KeptOnly(&kept)).await?;
    let known = Known::of_tools().await?;
    let image = box_images::current().await?;
    let newest_t3 = latest::newest_t3(&known);
    let parts = Part::all();

    let mut boxes = Vec::new();
    let mut failed_updates = Vec::new();
    for ((record, _), row) in seen.iter().zip(rows) {
        if let Some(launch) = LaunchChange::query()
            .filter(LaunchChange::box_id.eq(record.id))
            .order_by(LaunchChange::id.desc())
            .first()
            .await?
        {
            let updates: Vec<FailedUpdate> = serde_json::from_str(&launch.failed_updates).unwrap_or_default();
            failed_updates.extend(updates.into_iter().map(|update| {
                Failed {
                    box_id: row.id.to_string(),
                    machine: record.machine.clone(),
                    label: sources::tools()
                        .iter()
                        .find(|tool| tool.mise == update.tool)
                        .map_or_else(|| update.tool.clone(), |tool| tool.label.clone()),
                    update,
                    job: launch.job_id,
                    ended_at: launch.ended_at,
                }
            }));
        }
        let last = state::last(record).await?;
        let known_state = knowledge(record, last.as_ref()).await?;
        let box_state = last.as_ref().map(|observed| &observed.state);
        let cells: Vec<Cell> = parts.iter().map(|part| part.cell(box_state, &known)).collect();
        boxes.push(BoxTools {
            repository: {
                let target = record.target()?;
                target
                    .repository()
                    .map_or_else(|| target.to_string(), ToString::to_string)
            },
            can_reach: row.reach,
            t3: box_state.map(|state| t3_of(state, newest_t3)),
            behind: cells.iter().filter(|cell| cell.status == Status::Behind).count(),
            restart_t3: cells.iter().filter(|cell| cell.status == Status::RestartT3).count(),
            not_installed: cells.iter().filter(|cell| cell.status == Status::NotInstalled).count(),
            waiting_models: box_state.and_then(|state| state.waiting_models.clone()),
            known: known_state,
            cells,
            row,
        });
    }

    let repositories: Vec<(u64, String)> = seen
        .iter()
        .filter_map(|(record, _)| {
            let repository = record.target().ok()?.repository()?.to_string();
            record.github_repository_id.map(|id| (id, repository))
        })
        .collect();
    let image_history = super::images::history(&repositories).await?;

    let tools = parts
        .iter()
        .enumerate()
        .map(|(at, part)| {
            let mut row = part.row(&known, &image);
            for shown in &boxes {
                let last_known = !matches!(shown.known, Knowledge::Current { .. });
                let counts = &mut row.counts;
                match (shown.cells[at].status, &shown.known) {
                    (_, Knowledge::Unknown { .. }) | (Status::Unknown, _) => counts.unknown += 1,
                    (Status::Absent, _) => counts.absent += 1,
                    (Status::Off, _) => counts.off += 1,
                    (Status::NotInstalled, _) if last_known => counts.last_known_not_installed += 1,
                    (Status::NotInstalled, _) => counts.not_installed += 1,
                    (Status::UpToDate, _) => counts.up_to_date += 1,
                    (Status::Behind, _) if last_known => counts.last_known_behind += 1,
                    (Status::Behind, _) => counts.behind += 1,
                    (Status::RestartT3, _) if last_known => counts.last_known_restart_t3 += 1,
                    (Status::RestartT3, _) => counts.restart_t3 += 1,
                }
            }
            row
        })
        .collect();

    Ok(Overview {
        scope,
        tools,
        waiting: boxes.iter().flat_map(waiting_of).collect(),
        failed_updates,
        boxes,
        image,
        image_history,
        upstream: known.health(),
        failures: failures(&known),
        states_as_of: kept.observed_at,
        sandcastle_error,
        github_error: viewer.github_error(),
    })
}

/// A tool or a pack, in the order the page shows them.
enum Part {
    Tool(&'static Tool),
    Plugin(&'static Plugin),
    Set(&'static SkillSet),
}

impl Part {
    fn all() -> Vec<Self> {
        sources::tools()
            .iter()
            .map(Self::Tool)
            .chain(sources::plugins().iter().map(Self::Plugin))
            .chain(sources::skill_sets().iter().map(Self::Set))
            .collect()
    }

    fn key(&self) -> String {
        match self {
            Self::Tool(tool) => tool.mise.clone(),
            Self::Plugin(plugin) => format!("pack:{}", plugin.name),
            Self::Set(set) => format!("pack:{}", set.name),
        }
    }

    fn row(&self, known: &Known, image: &BoxImage) -> ToolRow {
        let (kind, label, spec, newest, lookup) = match self {
            Self::Tool(tool) => (
                ToolKind::Tool,
                tool.label.clone(),
                Some(tool.spec.clone()),
                tool_newest(tool, known),
                tool_lookup(tool, known),
            ),
            Self::Plugin(plugin) => (
                ToolKind::Pack,
                plugin.name.clone(),
                None,
                plugin_newest(plugin, known),
                Some(releases_lookup(known, &plugin.repo)),
            ),
            Self::Set(set) => (
                ToolKind::Pack,
                set.name.clone(),
                None,
                set_newest(set, known),
                Some(branch_lookup(known, &set.repo, &set.branch)),
            ),
        };
        ToolRow {
            key: self.key(),
            kind,
            label,
            spec,
            newest,
            lookup,
            image: self.image_version(image),
            counts: Counts::default(),
        }
    }

    fn image_version(&self, image: &BoxImage) -> ImageVersion {
        let Self::Tool(tool) = self else {
            return ImageVersion {
                version: None,
                note: Some("not recorded for packs"),
            };
        };
        let note = |note| ImageVersion {
            version: None,
            note: Some(note),
        };
        match (&image.tools, image.read_at) {
            (Some(tools), _) => match tools.get(&tool.mise) {
                Some(version) => ImageVersion {
                    version: Some(version.clone()),
                    note: None,
                },
                None => note("not in this build"),
            },
            (None, None) => note("the Box image was not read yet"),
            (None, Some(_)) => note("not recorded for this build"),
        }
    }

    fn cell(&self, state: Option<&BoxState>, known: &Known) -> Cell {
        let key = self.key();
        let unknown = |version: Option<String>| Cell {
            key: key.clone(),
            version,
            status: Status::Unknown,
            runs: None,
        };
        let Some(state) = state else {
            return unknown(None);
        };
        match self {
            Self::Tool(tool) => tool_cell(key.clone(), tool, state, known),
            Self::Plugin(plugin) => {
                let versions = preview::plugin_versions(state, plugin);
                let version = preview::versions_phrase(&versions);
                // A harness whose plugin list the Box could not read says nothing of the pack there.
                let unread = versions.iter().any(|(harness, _)| match harness {
                    Harness::Claude => state.plugins.claude.is_none(),
                    Harness::Codex => state.plugins.codex.is_none(),
                    Harness::Agy => false,
                });
                let latest = known.latest(&plugin.repo).map(|release| String::from(release.version));
                Cell {
                    status: pack_status(
                        state,
                        &plugin.name,
                        &versions,
                        unread,
                        latest.as_deref().map(|latest| move |have: &str| at_least(have, latest)),
                    ),
                    ..unknown(version)
                }
            }
            Self::Set(set) => {
                let commits = preview::set_commits(state, set);
                let shown: Vec<(_, Option<String>)> = commits
                    .iter()
                    .map(|(harness, commit)| (*harness, commit.as_deref().map(preview::short)))
                    .collect();
                let head = known.head(&set.repo, &set.branch);
                Cell {
                    status: pack_status(
                        state,
                        &set.name,
                        &commits,
                        false,
                        head.map(|head| move |commit: &str| commit == head),
                    ),
                    ..unknown(preview::versions_phrase(&shown))
                }
            }
        }
    }
}

/// A pack's status from what each agent CLI on the Box has, as the relaunch preview decides it: a pack
/// turned off is `Off`; one the Launch would put where an agent lacks it, or has an older copy, is
/// `NotInstalled` (no agent has it) or `Behind`; `current` is `None` when the newest is not known.
fn pack_status(
    state: &BoxState,
    name: &str,
    copies: &[(Harness, Option<String>)],
    unread: bool,
    current: Option<impl Fn(&str) -> bool>,
) -> Status {
    if copies.is_empty() {
        return Status::Absent;
    }
    if !preview::wants(state, name) {
        return Status::Off;
    }
    if unread {
        return Status::Unknown;
    }
    if copies.iter().all(|(_, copy)| copy.is_none()) {
        return Status::NotInstalled;
    }
    let Some(current) = current else {
        return Status::Unknown;
    };
    match copies.iter().all(|(_, copy)| copy.as_deref().is_some_and(&current)) {
        true => Status::UpToDate,
        false => Status::Behind,
    }
}

fn tool_cell(key: String, tool: &Tool, state: &BoxState, known: &Known) -> Cell {
    let Some(tools) = &state.tools else {
        return Cell {
            key,
            version: None,
            status: Status::Unknown,
            runs: None,
        };
    };
    let installed = tools.get(&tool.mise).cloned();
    let is_t3 = tool.mise == sources::T3_MISE;
    let runs = if is_t3 {
        state.t3_running.clone().filter(|running| {
            installed
                .as_deref()
                .is_some_and(|installed| !at_least(running, installed))
        })
    } else {
        state
            .t3_older_agents()
            .into_iter()
            .find(|agent| agent.name == tool.label)
            .map(|agent| agent.running)
    };
    let status = match (&installed, latest::newest(tool, known)) {
        // Every tool of the Box image's mise.toml is one a relaunch installs.
        (None, _) if runs.is_none() => Status::NotInstalled,
        // The running T3 uses an older version than the installed one, whatever is newest.
        (Some(_), Newest::Unknown(_)) if runs.is_some() => Status::RestartT3,
        (_, Newest::Unknown(_)) => Status::Unknown,
        (have, Newest::Release(newest)) => {
            let newest = String::from(newest);
            match have {
                Some(have) if at_least(have, &newest) && runs.is_some() => Status::RestartT3,
                Some(have) if at_least(have, &newest) => Status::UpToDate,
                // A relaunch installs the newest; for T3 the running one moves only with a restart,
                // which the relaunch sheet offers.
                _ => Status::Behind,
            }
        }
    };
    Cell {
        key,
        version: installed,
        status,
        runs,
    }
}

fn t3_of(state: &BoxState, newest: Option<Version>) -> t3_version::Shown {
    let installed = state.tools.as_ref().and_then(|tools| tools.get(sources::T3_MISE));
    t3_version::Shown::new(
        Versions {
            running: state.t3_running.as_deref().and_then(|v| v.parse().ok()),
            installed: installed.and_then(|v| v.parse().ok()),
        },
        newest,
        state.t3_older_agents(),
    )
}

fn tool_newest(tool: &Tool, known: &Known) -> NewestRelease {
    let version = match latest::newest(tool, known) {
        Newest::Release(version) => String::from(version),
        Newest::Unknown(why) => {
            // The lookup's own error says why, once, beside it.
            let why = match why.starts_with("the release lookup failed: ") {
                true => "the release lookup failed".to_owned(),
                false => why,
            };
            return NewestRelease {
                unknown_why: Some(why),
                ..NewestRelease::default()
            };
        }
    };
    let (date, date_kind, url) = match &tool.lookup {
        Lookup::GitHub(repo) => {
            let release = known
                .releases
                .get(repo)
                .and_then(|releases| releases.items.iter().find(|r| String::from(r.version) == version));
            (
                release.and_then(|r| r.published_at.clone()),
                release
                    .and_then(|r| r.published_at.as_ref())
                    .map(|_| DateKind::Released),
                release.map(|r| r.url.clone()),
            )
        }
        _ => {
            let dated = known
                .listed
                .get(&tool.mise)
                .and_then(|listed| listed.dates.get(&version));
            (
                dated.map(|d| d.date.clone()),
                dated.map(|d| d.kind),
                sources::tool_link(tool, &version),
            )
        }
    };
    NewestRelease {
        version: Some(version),
        date,
        date_kind,
        url,
        unknown_why: None,
    }
}

fn plugin_newest(plugin: &Plugin, known: &Known) -> NewestRelease {
    match known.latest(&plugin.repo) {
        Some(release) => NewestRelease {
            version: Some(String::from(release.version)),
            date_kind: release.published_at.as_ref().map(|_| DateKind::Released),
            date: release.published_at.clone(),
            url: Some(release.url.clone()),
            unknown_why: None,
        },
        None => NewestRelease {
            unknown_why: Some(
                known
                    .releases
                    .get(&plugin.repo)
                    .and_then(|r| r.error.as_ref())
                    // The pack's lookup says why, once, beside it.
                    .map_or("not looked up yet", |_| "the release lookup failed")
                    .into(),
            ),
            ..NewestRelease::default()
        },
    }
}

fn set_newest(set: &SkillSet, known: &Known) -> NewestRelease {
    match known.head(&set.repo, &set.branch) {
        Some(head) => NewestRelease {
            version: Some(preview::short(head)),
            url: Some(format!("https://github.com/{}/commit/{head}", set.repo)),
            ..NewestRelease::default()
        },
        None => NewestRelease {
            unknown_why: Some(
                known
                    .branches
                    .get(&(set.repo.clone(), set.branch.clone()))
                    .and_then(|b| b.error.as_ref())
                    .map_or("not looked up yet", |_| "the branch lookup failed")
                    .into(),
            ),
            ..NewestRelease::default()
        },
    }
}

/// One lookup of the upstream refresh: where, when it was last asked and last answered, and why
/// its last ask failed. The source is named here from which cache entry was read, so an entry kept
/// before #576 is named too; the stored strings are the refresh's own.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LookupState {
    pub source: String,
    pub checked_at: Option<Timestamp>,
    /// `None` when it never answered, or last answered before the Kitchen noted it.
    pub answered_at: Option<Timestamp>,
    pub error: Option<String>,
}

fn lookup_of(
    source: String,
    checked_at: Option<Timestamp>,
    answered_at: Option<Timestamp>,
    error: Option<&String>,
) -> LookupState {
    LookupState {
        source,
        checked_at,
        answered_at,
        error: error.cloned(),
    }
}

fn releases_lookup(known: &Known, repo: &str) -> LookupState {
    let found = known.releases.get(repo);
    LookupState {
        error: found
            .and_then(|r| r.error.as_deref())
            .map(|error| upstream::releases_reason(repo, error)),
        ..lookup_of(
            format!("GitHub releases of {repo}"),
            found.and_then(|r| r.checked_at),
            found.and_then(|r| r.answered_at),
            None,
        )
    }
}

fn branch_lookup(known: &Known, repo: &str, branch: &str) -> LookupState {
    let found = known.branches.get(&(repo.to_owned(), branch.to_owned()));
    // The refresh prefixes its error with its own name of the ask (`upstream.rs`); `source` names it.
    let ask = format!("GitHub's branch {branch} of {repo}: ");
    LookupState {
        error: found
            .and_then(|b| b.error.as_deref())
            .map(|error| error.strip_prefix(ask.as_str()).unwrap_or(error).to_owned()),
        ..lookup_of(
            format!("GitHub branch {repo}@{branch}"),
            found.and_then(|b| b.checked_at),
            found.and_then(|b| b.answered_at),
            None,
        )
    }
}

fn tool_lookup(tool: &Tool, known: &Known) -> Option<LookupState> {
    let source = match &tool.lookup {
        Lookup::GitHub(repo) => return Some(releases_lookup(known, repo)),
        Lookup::Npm(package) => format!("npm registry ({package})"),
        Lookup::Node => "Node's release index".to_owned(),
        Lookup::OnePassword => "1Password update check".to_owned(),
        Lookup::Nowhere => return None,
    };
    let found = known.listed.get(&tool.mise);
    Some(lookup_of(
        source,
        found.and_then(|l| l.checked_at),
        found.and_then(|l| l.answered_at),
        found.and_then(|l| l.error.as_ref()),
    ))
}

/// Every lookup whose last ask failed, by source, each once.
fn failures(known: &Known) -> Vec<LookupState> {
    let tools = sources::tools().iter().filter_map(|tool| tool_lookup(tool, known));
    let plugins = sources::plugins()
        .iter()
        .map(|plugin| releases_lookup(known, &plugin.repo));
    let sets = sources::skill_sets()
        .iter()
        .map(|set| branch_lookup(known, &set.repo, &set.branch));
    let mut failed: Vec<LookupState> = tools.chain(plugins).chain(sets).filter(|l| l.error.is_some()).collect();
    failed.sort_by(|a, b| a.source.cmp(&b.source));
    failed.dedup_by(|a, b| a.source == b.source);
    failed
}

/// The mise name of the agent CLI a T3 provider runs, by the name of its cache file.
fn provider_tool(provider: &str) -> Option<&'static str> {
    match provider {
        "codex" => Some("codex"),
        "claudeAgent" => Some("claude"),
        "antigravity" => Some("github:google-antigravity/antigravity-cli"),
        _ => None,
    }
}

fn waiting_of(shown: &BoxTools) -> Vec<Waiting> {
    let Some(providers) = &shown.waiting_models else {
        return Vec::new();
    };
    let installed = |provider: &str| {
        let mise = provider_tool(provider)?;
        shown
            .cells
            .iter()
            .find(|cell| cell.key == mise)
            .and_then(|cell| cell.version.clone())
    };
    providers
        .iter()
        .flat_map(|provider| {
            let installed = installed(&provider.provider);
            provider.models.iter().map(move |model| Waiting {
                box_id: shown.row.id.to_string(),
                machine: shown.row.machine.clone(),
                provider: provider.provider.clone(),
                slug: model.slug.clone(),
                model: model.name.clone(),
                needs: model.min_version.clone(),
                has: provider.version.clone(),
                installed_suffices: installed
                    .as_deref()
                    .is_some_and(|have| at_least(have, &model.min_version)),
                installed: installed.clone(),
                checked_at: provider.checked_at.clone(),
            })
        })
        .collect()
}

/// Whether `have` is `newest` or newer: as versions, else as text.
fn at_least(have: &str, newest: &str) -> bool {
    match (have.parse::<Version>(), newest.parse::<Version>()) {
        (Ok(have), Ok(newest)) => have >= newest,
        _ => have == newest,
    }
}

#[cfg(test)]
mod tests {
    use super::super::upstream::{Branch, Release, Releases};
    use super::*;

    fn codex() -> &'static Tool {
        sources::tools().iter().find(|tool| tool.mise == "codex").unwrap()
    }

    fn known_codex(version: &str) -> Known {
        let mut known = Known::default();
        known.releases.insert(
            "openai/codex".into(),
            Releases {
                items: vec![Release {
                    tag: format!("rust-v{version}"),
                    version: version.parse().unwrap(),
                    name: None,
                    url: format!("https://github.com/openai/codex/releases/tag/rust-v{version}"),
                    published_at: Some("2026-12-20T10:00:00Z".into()),
                    notes: String::new(),
                }],
                ..Releases::default()
            },
        );
        known
    }

    fn state(codex: Option<&str>) -> BoxState {
        BoxState {
            tools: Some(codex.map(|v| ("codex".to_owned(), v.to_owned())).into_iter().collect()),
            ..BoxState::default()
        }
    }

    #[test]
    fn a_tool_is_behind_up_to_date_not_installed_or_unknown() {
        let known = known_codex("0.177.3");
        let status = |state: &BoxState, known: &Known| tool_cell("codex".into(), codex(), state, known).status;
        assert_eq!(status(&state(Some("0.174.0")), &known), Status::Behind);
        assert_eq!(status(&state(Some("0.177.3")), &known), Status::UpToDate);
        assert_eq!(status(&state(Some("0.180.0")), &known), Status::UpToDate);
        assert_eq!(
            status(&state(None), &known),
            Status::NotInstalled,
            "a tool of the Box image a relaunch installs"
        );
        assert_eq!(status(&state(Some("0.174.0")), &Known::default()), Status::Unknown);
        assert_eq!(
            status(&BoxState::default(), &known),
            Status::Unknown,
            "mise did not say"
        );
    }

    fn known_pack(plugin: &Plugin, version: &str) -> Known {
        let mut known = Known::default();
        known.releases.insert(
            plugin.repo.clone(),
            Releases {
                items: vec![Release {
                    tag: format!("v{version}"),
                    version: version.parse().unwrap(),
                    name: None,
                    url: format!("https://github.com/{}/releases/tag/v{version}", plugin.repo),
                    published_at: None,
                    notes: String::new(),
                }],
                ..Releases::default()
            },
        );
        known
    }

    /// A Box with Claude Code and Codex, and `claude` and `codex` as each one's copy of the pack.
    fn with_pack(plugin: &Plugin, claude: Option<&str>, codex: Option<&str>) -> BoxState {
        BoxState {
            agents: vec![Harness::Claude, Harness::Codex],
            plugins: state::Plugins {
                claude: Some(
                    claude
                        .map(|v| (plugin.id.clone(), Some(v.to_owned())))
                        .into_iter()
                        .collect(),
                ),
                codex: Some(codex.map(|v| (plugin.codex_key(), v.to_owned())).into_iter().collect()),
            },
            ..BoxState::default()
        }
    }

    #[test]
    fn a_pack_a_relaunch_would_bring_is_not_installed_or_behind_and_never_up_to_date() {
        let plugin = &sources::plugins()[0];
        let known = known_pack(plugin, "1.2.0");
        let part = Part::Plugin(plugin);
        let status = |state: &BoxState, known: &Known| part.cell(Some(state), known).status;

        assert_eq!(
            status(&with_pack(plugin, Some("1.2.0"), Some("1.2.0")), &known),
            Status::UpToDate
        );
        assert_eq!(
            status(&with_pack(plugin, None, None), &known),
            Status::NotInstalled,
            "no agent has it, and the Launch puts it there"
        );
        assert_eq!(
            status(&with_pack(plugin, Some("1.2.0"), None), &known),
            Status::Behind,
            "one agent at the newest does not hide another without it"
        );
        assert_eq!(
            status(&with_pack(plugin, Some("1.1.0"), Some("1.2.0")), &known),
            Status::Behind
        );

        let mut off = with_pack(plugin, None, None);
        off.packs.insert(plugin.name.clone(), state::Choice::Off);
        assert_eq!(
            status(&off, &known),
            Status::Off,
            "turned off on the Box: nothing to update"
        );

        let mut unread = with_pack(plugin, Some("1.2.0"), None);
        unread.plugins.codex = None;
        assert_eq!(
            status(&unread, &known),
            Status::Unknown,
            "Codex's plugin list was not read"
        );
        assert_eq!(
            status(&with_pack(plugin, None, None), &Known::default()),
            Status::NotInstalled
        );
        assert_eq!(status(&BoxState::default(), &known), Status::Absent, "no agent CLI");
    }

    #[test]
    fn a_skill_set_no_agent_was_given_is_not_installed() {
        let set = &sources::skill_sets()[0];
        let state = BoxState {
            agents: vec![Harness::Claude],
            ..BoxState::default()
        };
        assert_eq!(
            Part::Set(set).cell(Some(&state), &Known::default()).status,
            Status::NotInstalled
        );
        assert_eq!(
            Part::Set(set).cell(None, &Known::default()).status,
            Status::Unknown,
            "never said"
        );
    }

    #[test]
    fn an_installed_tool_that_the_running_t3_keeps_older_waits_for_a_t3_restart() {
        let known = known_codex("0.180.0");
        let mut state = state(Some("0.180.0"));
        state.t3_agents = Some([("codex".to_owned(), "0.174.0".to_owned())].into());
        let cell = tool_cell("codex".into(), codex(), &state, &known);
        assert_eq!(cell.status, Status::RestartT3, "a relaunch would install nothing new");
        assert_eq!(cell.runs.as_deref(), Some("0.174.0"));

        let unlooked = tool_cell("codex".into(), codex(), &state, &Known::default());
        assert_eq!(unlooked.status, Status::RestartT3, "whatever the newest is");

        let mut older = state.clone();
        older.tools = Some([("codex".to_owned(), "0.177.0".to_owned())].into());
        let cell = tool_cell("codex".into(), codex(), &older, &known);
        assert_eq!(cell.status, Status::Behind, "a relaunch installs the newest");
    }

    #[test]
    fn a_failed_releases_lookup_says_each_reason_once_without_its_source() {
        let both = "GitHub's latest release of openai/codex: answered HTTP 504; \
                    GitHub releases of openai/codex: answered HTTP 504";
        assert_eq!(upstream::releases_reason("openai/codex", both), "answered HTTP 504");
        let differ = "GitHub's latest release of openai/codex: did not answer; \
                      GitHub's rate limit was used up";
        assert_eq!(
            upstream::releases_reason("openai/codex", differ),
            "latest release: did not answer; GitHub's rate limit was used up"
        );
        let named = "GitHub's latest release of openai/codex: did not answer; \
                     GitHub releases of openai/codex: answered HTTP 502";
        assert_eq!(
            upstream::releases_reason("openai/codex", named),
            "latest release: did not answer; release list: answered HTTP 502"
        );
        assert_eq!(
            upstream::releases_reason("cli/cli", "GitHub answered HTTP 502"),
            "GitHub answered HTTP 502",
            "an entry from before is shown as stored"
        );

        let mut known = Known::default();
        let entry: Releases = serde_json::from_value(serde_json::json!({
            "etag": null, "checked_at": null, "error": both, "items": []
        }))
        .unwrap();
        known.releases.insert("openai/codex".into(), entry);
        let lookup = releases_lookup(&known, "openai/codex");
        assert_eq!(lookup.source, "GitHub releases of openai/codex");
        assert_eq!(lookup.error.as_deref(), Some("answered HTTP 504"));
    }

    #[test]
    fn a_failed_branch_lookup_and_a_pack_s_newest_say_the_reason_once() {
        let mut known = Known::default();
        let set = &sources::skill_sets()[0];
        let entry: Branch = serde_json::from_value(serde_json::json!({
            "etag": null, "checked_at": null,
            "error": format!("GitHub's branch {} of {}: answered HTTP 502", set.branch, set.repo),
            "head": null
        }))
        .unwrap();
        known.branches.insert((set.repo.clone(), set.branch.clone()), entry);
        let lookup = branch_lookup(&known, &set.repo, &set.branch);
        assert_eq!(lookup.error.as_deref(), Some("answered HTTP 502"));
        assert_eq!(
            set_newest(set, &known).unknown_why.as_deref(),
            Some("the branch lookup failed")
        );

        let plugin = &sources::plugins()[0];
        let entry: Releases = serde_json::from_value(serde_json::json!({
            "etag": null, "checked_at": null,
            "error": format!("GitHub releases of {}: did not answer", plugin.repo), "items": []
        }))
        .unwrap();
        known.releases.insert(plugin.repo.clone(), entry);
        assert_eq!(
            plugin_newest(plugin, &known).unknown_why.as_deref(),
            Some("the release lookup failed")
        );
    }

    #[test]
    fn a_failed_lookup_is_named_by_the_cache_entry_it_came_from() {
        let mut known = known_codex("0.177.3");
        let old: Releases =
            serde_json::from_str(r#"{"etag":null,"checked_at":null,"error":"GitHub answered HTTP 502","items":[]}"#)
                .unwrap();
        known.releases.insert("cli/cli".into(), old);
        let names: Vec<String> = failures(&known).into_iter().map(|l| l.source).collect();
        assert_eq!(names, ["GitHub releases of cli/cli"]);
        let t3 = sources::tools().iter().find(|t| t.mise == "npm:t3").unwrap();
        assert_eq!(tool_lookup(t3, &known).unwrap().source, "npm registry (t3)");
        assert_eq!(
            releases_lookup(&known, "cli/cli").answered_at,
            None,
            "an entry from before reads"
        );
    }

    #[test]
    fn the_newest_release_carries_its_date_and_link() {
        let newest = tool_newest(codex(), &known_codex("0.177.3"));
        assert_eq!(newest.version.as_deref(), Some("0.177.3"));
        assert_eq!(newest.date_kind, Some(DateKind::Released));
        assert!(newest.url.unwrap().ends_with("rust-v0.177.3"));
        let unknown = tool_newest(codex(), &Known::default());
        assert_eq!(unknown.unknown_why.as_deref(), Some("not looked up yet"));
    }
}
