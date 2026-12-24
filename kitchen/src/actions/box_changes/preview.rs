//! What a relaunch would change on a Box: each part of the Box (`Part`), what it has now and what
//! this Kitchen's Launch would give it, decided the way `box.sh` decides it. A pure function of
//! the Box's state, what GitHub said (`upstream::Known`) and the file contents the Kitchen keeps,
//! so the card, the preview, `sc` and MCP give one answer.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::diff;
use super::latest::{self, Newest};
use super::sources::{self, Plugin, SkillSet, Tool};
use super::state::{BoxState, Choice, Harness, OlderAgent};
use super::upstream::{Commit, Known, Release};
use super::{Embedded, embedded};
use crate::actions::launch::KitchenSetup;
use crate::actions::t3_version::Version;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Tools,
    SkillPacks,
    KitchenSkills,
    Instructions,
    Setup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Updated,
    Removed,
    /// Left as it is: someone's own copy.
    Kept,
    /// Not on the Box, and the repository does not want it.
    Off,
    /// What the Launch does here could not be told: the Box or GitHub did not say.
    Unknown,
    /// Runs again, with a result nobody can tell in advance.
    Runs,
}

impl Change {
    pub fn counts(self) -> bool {
        matches!(self, Self::Added | Self::Updated | Self::Removed)
    }
}

/// One part of the Box and what a relaunch does to it.
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub group: Group,
    pub name: String,
    pub change: Change,
    pub from: Option<String>,
    pub to: Option<String>,
    /// One sentence on where or why: the harnesses, a choice of the repository, a copy left alone.
    pub note: Option<String>,
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changelog: Option<Changelog>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Changelog {
    /// Release notes, newest first. `complete` is false when GitHub did not list every release between.
    Releases {
        releases: Vec<Release>,
        complete: bool,
    },
    Commits {
        commits: Vec<Commit>,
        total: usize,
        url: String,
    },
    Files {
        files: Vec<FileChange>,
    },
    Unavailable {
        why: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct FileChange {
    pub path: String,
    pub change: Change,
    /// A unified diff from the Box's copy, when the Kitchen knows that copy's content.
    pub diff: Option<String>,
    /// Lines of the new file.
    pub lines: Option<usize>,
}

/// Every entry and the line that sums them up.
#[derive(Debug, Clone, Serialize)]
pub struct Built {
    pub summary: String,
    pub count: usize,
    pub entries: Vec<Entry>,
}

/// The contents of earlier Kitchen files by digest, to show what changed in them.
pub type Blobs = BTreeMap<String, String>;

pub const INSTRUCTIONS: &[&str] = &[
    "session.md",
    "read-only.md",
    "read-only-fork.md",
    "read-only-fork-first.md",
    "read-only-install.md",
    "read-only-patch.md",
];
/// The files whose parts are tools and skill packs: they change nothing on their own.
const PINS: &[&str] = &["mise.toml", "mise.lock", "plugins.toml"];
/// The skills a Launch copies to every agent, and the one it gives Claude Code and Codex.
pub const SANDCASTLE: &str = "sandcastle";
const SETUP_NOTE: &str = "The Launch reads kitchen-setup.toml from the branch again and runs the repository's setup task again. What that does cannot be told in advance.";

/// What a relaunch brings a Box with this state. `None`: the Box never said. `detail` adds the changelogs.
pub fn build(state: Option<&BoxState>, known: &Known, blobs: &Blobs, detail: bool) -> Built {
    let files = embedded();
    let mut entries = Vec::new();
    for tool in sources::tools() {
        entries.extend(tool_entry(tool, state, known, detail));
    }
    let wanted = wanted_plugins(state);
    for plugin in sources::plugins() {
        entries.extend(plugin_entry(plugin, state, &wanted, known, detail));
    }
    for set in sources::skill_sets() {
        entries.extend(set_entry(set, state, &wanted, known, detail));
    }
    entries.extend(skill_entries(state, files, blobs, detail));
    entries.extend(file_entries(state, files, blobs, detail));
    entries.push(Entry {
        group: Group::Setup,
        name: "kitchen-setup.toml and setup".into(),
        change: Change::Runs,
        from: None,
        to: None,
        note: Some(match &wanted.setup {
            Setup::Unreadable => format!("{SETUP_NOTE} The Box's copy from the last Launch could not be read."),
            _ => SETUP_NOTE.to_owned(),
        }),
        link: None,
        changelog: None,
    });
    let count = entries.iter().filter(|entry| entry.change.counts()).count();
    Built {
        summary: summary(state.is_some(), &entries),
        count,
        entries,
    }
}

fn summary(known: bool, entries: &[Entry]) -> String {
    if !known {
        return "Not known yet: this Box has not said what it has.".into();
    }
    let mut words: Vec<String> = Vec::new();
    let mut new_skills = 0;
    let mut updated_skills = 0;
    let mut instructions = false;
    let mut scripts = false;
    for entry in entries.iter().filter(|entry| entry.change.counts()) {
        match (entry.group, entry.change) {
            (Group::Tools | Group::SkillPacks, Change::Removed) => words.push(format!("{} removed", entry.name)),
            (Group::Tools | Group::SkillPacks, _) => {
                words.push(
                    entry
                        .to
                        .as_ref()
                        .map_or_else(|| entry.name.clone(), |to| format!("{} {to}", entry.name)),
                );
            }
            (Group::KitchenSkills, Change::Added) => new_skills += 1,
            (Group::KitchenSkills, _) => updated_skills += 1,
            (Group::Instructions, _) if entry.name == BOX_SCRIPTS => scripts = true,
            (Group::Instructions, _) => instructions = true,
            (Group::Setup, _) => {}
        }
    }
    let plural = |n: usize, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    if new_skills > 0 {
        words.push(plural(new_skills, "new skill"));
    }
    if updated_skills > 0 {
        words.push(plural(updated_skills, "updated skill"));
    }
    if instructions {
        words.push("new instructions".into());
    }
    if scripts {
        words.push("Box scripts".into());
    }
    if words.is_empty() {
        let unknown: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.change == Change::Unknown)
            .map(|entry| entry.name.as_str())
            .collect();
        return if unknown.is_empty() {
            "Up to date.".into()
        } else {
            format!("Up to date as far as known: {} could not be checked.", join(&unknown))
        };
    }
    const SHOWN: usize = 4;
    let more = words.len().saturating_sub(SHOWN);
    words.truncate(SHOWN);
    let mut line = format!("Relaunch brings: {}", words.join(", "));
    if more > 0 {
        line.push_str(&format!(" and {more} more"));
    }
    line
}

fn join(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn sentences<const N: usize>(parts: [Option<String>; N]) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

fn harness_list(harnesses: &[Harness]) -> String {
    join(&harnesses.iter().map(|h| h.label()).collect::<Vec<_>>())
}

fn releases(known: &Known, repo: &str, from: Option<&str>, to: &str) -> Option<Changelog> {
    let Ok(to) = to.parse::<Version>() else {
        return None;
    };
    let from = from.and_then(|from| from.parse::<Version>().ok());
    let releases = known.between(repo, from, to);
    if releases.is_empty() {
        let why = match known.releases.get(repo).and_then(|releases| releases.error.clone()) {
            Some(error) => format!("The release notes could not be read: {error}."),
            None if known.releases.contains_key(repo) => "GitHub lists no release notes for these versions.".into(),
            None => "The release notes have not been read from GitHub yet.".into(),
        };
        return Some(Changelog::Unavailable { why });
    }
    let complete = releases.iter().any(|release| release.version == to);
    Some(Changelog::Releases { releases, complete })
}

fn tool_entry(tool: &Tool, state: Option<&BoxState>, known: &Known, detail: bool) -> Option<Entry> {
    let tools = state.and_then(|state| state.tools.as_ref());
    let have = tools.and_then(|tools| tools.get(&tool.mise)).map(String::as_str);
    let is_t3 = tool.mise == sources::T3_MISE;
    let running = state.and_then(|state| state.t3_running.as_deref()).filter(|_| is_t3);
    // T3's move is from the T3 that runs: an installed newer one waits for Update T3.
    let from = running.or(have);
    let mut entry = Entry {
        group: Group::Tools,
        name: tool.label.clone(),
        change: Change::Updated,
        from: from.map(str::to_owned),
        to: None,
        note: None,
        link: None,
        changelog: None,
    };
    if tools.is_none() {
        entry.change = Change::Unknown;
        entry.link = from.and_then(|from| sources::tool_link(tool, from));
        entry.note = Some(match state {
            Some(_) => "mise did not say which version the Box has.".into(),
            None => "Not known what the Box has.".into(),
        });
        return Some(entry);
    }
    let to = match latest::newest(tool, known) {
        Newest::Release(version) => String::from(version),
        Newest::Unknown(why) => {
            entry.change = Change::Unknown;
            entry.link = from.and_then(|from| sources::tool_link(tool, from));
            entry.note = Some(match have {
                Some(have) => format!("No release is known ({why}), so the Launch keeps {have}."),
                None => format!("No release is known ({why}), so the Launch cannot install it."),
            });
            return Some(entry);
        }
    };
    let older_agents = match (is_t3, state) {
        (true, Some(state)) => state.t3_older_agents(),
        _ => Vec::new(),
    };
    if from.is_some_and(|from| at_least(from, &to)) {
        // A T3 started through its shim keeps the agent CLIs of its start: only a restart moves them.
        let running = running.filter(|_| !older_agents.is_empty())?;
        entry.change = Change::Kept;
        entry.to = Some(running.to_owned());
        entry.link = sources::tool_link(tool, running);
        entry.note = Some(older_agents_note(running, &older_agents));
        return Some(entry);
    }
    entry.link = sources::tool_link(tool, &to);
    if from.is_none() {
        entry.change = Change::Added;
    }
    if is_t3 {
        // `have` is the T3 the Box's config.toml names, which T3's unit starts after a crash or a reboot.
        entry.note = Some(match (running, have) {
            (Some(running), Some(named)) if named != running => format!(
                "T3 {running} runs. A relaunch installs {to} and leaves T3 {running} running. Update T3 (Restart T3 now, in Update / relaunch box) restarts T3 onto {to}, which ends every agent session on the Box; until then T3's unit starts T3 {named}, the one the Box's mise config names."
            ),
            (Some(running), _) => format!(
                "T3 {running} runs. A relaunch installs {to} and leaves T3 {running} running. Update T3 (Restart T3 now, in Update / relaunch box) restarts T3 onto {to}, which ends every agent session on the Box; until then T3's unit keeps starting {running}."
            ),
            (None, _) => format!("A relaunch installs {to}; T3 starts with it when it does not answer."),
        });
        if let (Some(running), Some(note)) = (running, entry.note.as_mut())
            && !older_agents.is_empty()
        {
            note.push(' ');
            note.push_str(&older_agents_note(running, &older_agents));
        }
    }
    if detail && let Some(repo) = &tool.repo {
        entry.changelog = releases(known, repo, entry.from.as_deref(), &to);
    }
    entry.to = Some(to);
    Some(entry)
}

/// T3 reads a ready Codex's models only when it starts, on a sign-in change, or on its own Refresh button
/// (implementation-notes.md, 2026-12-24 "What T3 reads when Codex moves").
fn older_agents_note(running: &str, agents: &[OlderAgent]) -> String {
    format!(
        "T3 {running} runs with {}: Update T3 (Restart T3 now, in Update / relaunch box) restarts T3, which ends every agent session on the Box. Until then every new session runs the older version, and the newer one's models appear in T3's picker only after the restart.",
        OlderAgent::phrase(agents)
    )
}

/// Whether the Box's version is the newest or newer: compared as versions, else as text.
fn at_least(have: &str, newest: &str) -> bool {
    match (have.parse::<Version>(), newest.parse::<Version>()) {
        (Ok(have), Ok(newest)) => have >= newest,
        _ => have == newest,
    }
}

/// The packs the Box's last `kitchen-setup.toml` wants: the default the Box's own choices change.
enum Setup {
    All,
    Only(BTreeSet<String>),
    /// `box.sh` cannot read it either, and then changes no pack, whatever the Box chose.
    Unreadable,
}

/// The packs a Launch wants, as `kitchen.py` decides it: the default, then each choice made on the Box.
struct Wanted {
    setup: Setup,
    choices: BTreeMap<String, Choice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Want {
    On,
    /// Wanted because it was turned on on this Box, over a repository that leaves it out.
    TurnedOn,
    Off(OffBy),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OffBy {
    Repository,
    ThisBox,
}

impl Wanted {
    fn of(&self, name: &str) -> Want {
        let default = match &self.setup {
            Setup::Unreadable => return Want::On,
            Setup::All => true,
            Setup::Only(names) => names.contains(name),
        };
        match (self.choices.get(name), default) {
            (Some(Choice::Off), _) => Want::Off(OffBy::ThisBox),
            (Some(Choice::On), false) => Want::TurnedOn,
            (_, true) => Want::On,
            (None, false) => Want::Off(OffBy::Repository),
        }
    }

    fn wants(&self, name: &str) -> bool {
        !matches!(self.of(name), Want::Off(_))
    }
}

/// Whether a Launch of the Box would put the pack `name` there, as the preview decides it.
pub(super) fn wants(state: &BoxState, name: &str) -> bool {
    wanted_plugins(Some(state)).wants(name)
}

/// `None`: the Box never said, so it has every pack and no choice.
fn wanted_plugins(state: Option<&BoxState>) -> Wanted {
    let Some(state) = state else {
        return Wanted {
            setup: Setup::All,
            choices: BTreeMap::new(),
        };
    };
    let setup = match &state.setup {
        None => Setup::All,
        Some(text) => match KitchenSetup::parse_branch(text) {
            Ok(read) => match read.setup.plugins {
                None => Setup::All,
                Some(names) => Setup::Only(names.into_iter().collect()),
            },
            Err(_) => Setup::Unreadable,
        },
    };
    Wanted {
        setup,
        choices: state.packs.clone(),
    }
}

/// Why a pack is off, after "Off: " or "Removed from …: ".
fn off_because(by: OffBy, name: &str) -> String {
    match by {
        OffBy::Repository => "kitchen-setup.toml's [agents] plugins leaves it out".into(),
        OffBy::ThisBox => format!("turned off on this Box (`sc-skills off {name}`)"),
    }
}

/// The note of a pack that is off: nothing to do, or the Launch removes it where it is.
fn off_note(by: OffBy, name: &str, installed: &[Harness]) -> (Change, String) {
    let why = off_because(by, name);
    if installed.is_empty() {
        (Change::Off, format!("Off: {why}."))
    } else {
        (
            Change::Removed,
            format!("Removed from {}: {why}.", harness_list(installed)),
        )
    }
}

const TURNED_ON: &str = "On: turned on on this Box, which wins over kitchen-setup.toml's [agents] plugins.";

/// The versions per harness, as one phrase: `1.0.1`, or `1.0.0 (Claude Code), 1.0.1 (agy)`.
pub(super) fn versions_phrase(versions: &[(Harness, Option<String>)]) -> Option<String> {
    let mut by: BTreeMap<String, Vec<Harness>> = BTreeMap::new();
    for (harness, version) in versions {
        by.entry(version.clone().unwrap_or_else(|| "none".into()))
            .or_default()
            .push(*harness);
    }
    if by.keys().all(|version| version == "none") {
        return None;
    }
    if by.len() == 1 {
        return by.into_keys().next();
    }
    Some(
        by.into_iter()
            .map(|(version, harnesses)| format!("{version} ({})", harness_list(&harnesses)))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

fn plugin_entry(
    plugin: &Plugin,
    state: Option<&BoxState>,
    wanted: &Wanted,
    known: &Known,
    detail: bool,
) -> Option<Entry> {
    let latest = known.latest(&plugin.repo).map(|release| release.version);
    let mut entry = Entry {
        group: Group::SkillPacks,
        name: plugin.name.clone(),
        change: Change::Unknown,
        from: None,
        to: latest.map(String::from),
        note: None,
        link: Some(format!("https://github.com/{}/releases", plugin.repo)),
        changelog: None,
    };
    let Some(state) = state else {
        entry.note = Some("Not known what the Box has.".into());
        return wanted.wants(&plugin.name).then_some(entry);
    };
    let versions = plugin_versions(state, plugin);
    if versions.is_empty() {
        return None;
    }
    entry.from = versions_phrase(&versions);
    let installed: Vec<Harness> = versions.iter().filter(|(_, v)| v.is_some()).map(|(h, _)| *h).collect();
    let want = wanted.of(&plugin.name);
    if let Want::Off(by) = want {
        entry.to = None;
        let (change, note) = off_note(by, &plugin.name, &installed);
        entry.change = change;
        entry.note = Some(note);
        return Some(entry);
    }
    let turned_on = (want == Want::TurnedOn).then_some(TURNED_ON);
    let Some(latest) = latest else {
        entry.note = Some(sentences([
            Some(format!(
                "The newest release could not be read from GitHub ({}); the Launch installs the newest it finds.",
                known
                    .releases
                    .get(&plugin.repo)
                    .and_then(|r| r.error.clone())
                    .unwrap_or_else(|| "not asked yet".into())
            )),
            turned_on.map(str::to_owned),
        ]));
        return Some(entry);
    };
    let latest = String::from(latest);
    let behind: Vec<Harness> = versions
        .iter()
        .filter(|(_, version)| version.as_deref() != Some(latest.as_str()))
        .map(|(harness, _)| *harness)
        .collect();
    if behind.is_empty() {
        return None;
    }
    entry.change = if installed.is_empty() {
        Change::Added
    } else {
        Change::Updated
    };
    entry.note = Some(sentences([
        Some(format!("For {}.", harness_list(&behind))),
        turned_on.map(str::to_owned),
    ]));
    if detail {
        let oldest = versions
            .iter()
            .filter_map(|(_, version)| version.as_deref()?.parse::<Version>().ok())
            .min()
            .map(String::from);
        entry.changelog = releases(known, &plugin.repo, oldest.as_deref(), &latest);
    }
    Some(entry)
}

/// A plugin's version per harness on the Box; `None` where it is not installed.
pub(super) fn plugin_versions(state: &BoxState, plugin: &Plugin) -> Vec<(Harness, Option<String>)> {
    Harness::ALL
        .into_iter()
        .filter(|harness| state.has(*harness))
        .map(|harness| {
            let version = match harness {
                Harness::Claude => state
                    .plugins
                    .claude
                    .as_ref()
                    .and_then(|p| p.get(&plugin.id).cloned().flatten()),
                Harness::Codex => state
                    .plugins
                    .codex
                    .as_ref()
                    .and_then(|p| p.get(&plugin.codex_key()).cloned()),
                Harness::Agy => state.records.get(&format!("agy-{}", plugin.name)).cloned(),
            };
            (harness, version.filter(|version| !version.is_empty()))
        })
        .collect()
}

/// A skill set's commit per harness on the Box; `None` where the Launch never put it.
pub(super) fn set_commits(state: &BoxState, set: &SkillSet) -> Vec<(Harness, Option<String>)> {
    Harness::ALL
        .into_iter()
        .filter(|harness| state.has(*harness))
        .map(|harness| {
            (
                harness,
                sources::set_commit(&state.records, harness, &set.name).map(str::to_owned),
            )
        })
        .collect()
}

pub(super) fn short(commit: &str) -> String {
    commit.chars().take(7).collect()
}

fn set_entry(set: &SkillSet, state: Option<&BoxState>, wanted: &Wanted, known: &Known, detail: bool) -> Option<Entry> {
    let head = known.head(&set.repo, &set.branch);
    let mut entry = Entry {
        group: Group::SkillPacks,
        name: set.name.clone(),
        change: Change::Unknown,
        from: None,
        to: head.map(short),
        note: None,
        link: Some(format!("https://github.com/{}/commits/{}", set.repo, set.branch)),
        changelog: None,
    };
    let Some(state) = state else {
        entry.note = Some("Not known what the Box has.".into());
        return wanted.wants(&set.name).then_some(entry);
    };
    let commits = set_commits(state, set);
    if commits.is_empty() {
        return None;
    }
    let shown: Vec<(Harness, Option<String>)> = commits.iter().map(|(h, c)| (*h, c.as_deref().map(short))).collect();
    entry.from = versions_phrase(&shown);
    let given: Vec<Harness> = commits.iter().filter(|(_, c)| c.is_some()).map(|(h, _)| *h).collect();
    let mine: Vec<String> = Harness::ALL
        .iter()
        .flat_map(|h| state.changed.get(h).into_iter().flatten())
        .filter(|changed| changed.set == set.name)
        .map(|changed| changed.skill.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let kept = (!mine.is_empty()).then(|| {
        format!(
            "{} you changed, {}, {}.",
            if mine.len() == 1 { "The skill" } else { "The skills" },
            join(&mine.iter().map(String::as_str).collect::<Vec<_>>()),
            if mine.len() == 1 {
                "stays as it is"
            } else {
                "stay as they are"
            }
        )
    });
    let want = wanted.of(&set.name);
    if let Want::Off(by) = want {
        entry.to = None;
        let (change, note) = off_note(by, &set.name, &given);
        entry.change = change;
        entry.note = Some(sentences([Some(note), kept.filter(|_| change == Change::Removed)]));
        return Some(entry);
    }
    let turned_on = (want == Want::TurnedOn).then(|| TURNED_ON.to_owned());
    let Some(head) = head else {
        entry.note = Some(sentences([
            Some("The head of its branch could not be read from GitHub; the Launch copies whatever is newest.".into()),
            turned_on,
        ]));
        return Some(entry);
    };
    let behind: Vec<Harness> = commits
        .iter()
        .filter(|(_, commit)| commit.as_deref() != Some(head))
        .map(|(h, _)| *h)
        .collect();
    if behind.is_empty() {
        return None;
    }
    entry.change = if given.is_empty() {
        Change::Added
    } else {
        Change::Updated
    };
    entry.note = Some(sentences([
        Some(format!("For {}.", harness_list(&behind))),
        kept,
        turned_on,
    ]));
    if detail {
        let from = commits
            .iter()
            .find_map(|(h, c)| behind.contains(h).then_some(c.as_deref()).flatten());
        entry.changelog = Some(match from.and_then(|from| known.commits(&set.repo, from, head)) {
            Some(commits) => Changelog::Commits {
                commits: commits.items.clone(),
                total: commits.total,
                url: commits.url.clone(),
            },
            None if from.is_none() => Changelog::Unavailable {
                why: "The Box has no copy yet, so there is nothing to compare.".into(),
            },
            None => Changelog::Unavailable {
                why: "The commits between have not been read from GitHub yet.".into(),
            },
        });
    }
    Some(entry)
}

/// Where a Kitchen skill goes: `sandcastle` to Claude Code and Codex, the others to all three
/// (`box.sh`, step skill), whether or not the agent is installed.
fn destinations(name: &str) -> &'static [Harness] {
    if name == SANDCASTLE {
        &[Harness::Claude, Harness::Codex]
    } else {
        &Harness::ALL
    }
}

fn file_change(path: &str, old: Option<&str>, new: Option<&[u8]>, blobs: &Blobs, detail: bool) -> FileChange {
    let text = new.and_then(|bytes| std::str::from_utf8(bytes).ok());
    let change = match (old, new) {
        (None, _) => Change::Added,
        (Some(_), None) => Change::Removed,
        (Some(_), Some(_)) => Change::Updated,
    };
    let diff = detail
        .then(|| {
            let before = match old {
                Some(digest) => blobs.get(digest)?.as_str(),
                None => "",
            };
            diff::unified(before, text.unwrap_or_default())
        })
        .flatten();
    FileChange {
        path: path.to_owned(),
        change,
        diff,
        lines: text.map(|text| text.lines().count()),
    }
}

fn skill_entries(state: Option<&BoxState>, files: &Embedded, blobs: &Blobs, detail: bool) -> Vec<Entry> {
    let names = super::kitchen_skill_names();
    let mut entries = Vec::new();
    for name in &names {
        let prefix = format!("skills/{name}/");
        let new: BTreeMap<&str, (&str, &[u8])> = files
            .iter()
            .filter_map(|(path, file)| Some((path.strip_prefix(&prefix)?, (file.digest.as_str(), file.bytes))))
            .collect();
        let mut entry = Entry {
            group: Group::KitchenSkills,
            name: name.clone(),
            change: Change::Unknown,
            from: None,
            to: None,
            note: None,
            link: None,
            changelog: None,
        };
        let Some(state) = state else {
            entry.note = Some("Not known what the Box has.".into());
            entries.push(entry);
            continue;
        };
        let mut changed: BTreeMap<String, FileChange> = BTreeMap::new();
        let mut to: Vec<Harness> = Vec::new();
        let mut yours: Vec<Harness> = Vec::new();
        let mut edited: Vec<Harness> = Vec::new();
        let mut had = false;
        for &harness in destinations(name) {
            let copy = state.skills.get(&harness).and_then(|skills| skills.get(name));
            if let Some(copy) = copy {
                had = true;
                if name == SANDCASTLE && !copy.managed {
                    yours.push(harness);
                    continue;
                }
            }
            let empty = BTreeMap::new();
            let have = copy.map_or(&empty, |copy| &copy.files);
            let mut differs = false;
            for (rel, (digest, bytes)) in &new {
                let old = have.get(*rel).map(String::as_str);
                if old != Some(*digest) {
                    differs = true;
                    changed
                        .entry((*rel).to_owned())
                        .or_insert_with(|| file_change(rel, old, Some(bytes), blobs, detail));
                    let sent = state.sent.get(&format!("{prefix}{rel}"));
                    if old.is_some()
                        && sent.is_some_and(|sent| Some(sent.as_str()) != old)
                        && !edited.contains(&harness)
                    {
                        edited.push(harness);
                    }
                }
            }
            if name == SANDCASTLE {
                for rel in have.keys().filter(|rel| !new.contains_key(rel.as_str())) {
                    differs = true;
                    changed
                        .entry(rel.clone())
                        .or_insert_with(|| file_change(rel, Some(&have[rel]), None, blobs, detail));
                }
            }
            if differs {
                to.push(harness);
            }
        }
        if to.is_empty() && yours.is_empty() {
            continue;
        }
        let mut notes = Vec::new();
        if !to.is_empty() {
            entry.change = if had { Change::Updated } else { Change::Added };
            notes.push(format!("For {}.", harness_list(&to)));
        } else {
            entry.change = Change::Kept;
        }
        if !edited.is_empty() {
            notes.push(format!(
                "Changed on the Box since the last Launch in {}: the Launch replaces those files.",
                harness_list(&edited)
            ));
        }
        if !yours.is_empty() {
            notes.push(format!(
                "The copy in {} has no .sc-skill-version, so it is someone's own and stays as it is.",
                harness_list(&yours)
            ));
        }
        entry.note = Some(notes.join(" "));
        if detail && !changed.is_empty() {
            entry.changelog = Some(Changelog::Files {
                files: changed.into_values().collect(),
            });
        }
        entries.push(entry);
    }
    if let Some(state) = state {
        let gone: BTreeSet<&str> = state
            .sent
            .keys()
            .filter_map(|path| path.strip_prefix("skills/")?.split_once('/').map(|(name, _)| name))
            .filter(|name| !names.iter().any(|known| known == name))
            .collect();
        for name in gone {
            entries.push(Entry {
                group: Group::KitchenSkills,
                name: name.to_owned(),
                change: Change::Kept,
                from: None,
                to: None,
                note: Some("This Kitchen no longer sends it; the copies on the Box stay.".into()),
                link: None,
                changelog: None,
            });
        }
    }
    entries
}

pub const BOX_SCRIPTS: &str = "Box scripts";

/// A file of `box/` that counts under [`BOX_SCRIPTS`]: not a skill, an instruction or a pin.
/// `.mise/` holds mise's locks of the pins, which Tools shows, and the Box's script does not read
/// mise's own directory, where mise also writes.
pub(super) fn is_script(path: &str) -> bool {
    !path.starts_with("skills/")
        && !path.starts_with(".mise/")
        && !INSTRUCTIONS.contains(&path)
        && !PINS.contains(&path)
}

fn file_entries(state: Option<&BoxState>, files: &Embedded, blobs: &Blobs, detail: bool) -> Vec<Entry> {
    let Some(state) = state else {
        return Vec::new();
    };
    if !state.launched {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for name in INSTRUCTIONS {
        let new = files.get(*name);
        let old = state.sent.get(*name).map(String::as_str);
        if new.map(|file| file.digest.as_str()) == old {
            continue;
        }
        entries.push(Entry {
            group: Group::Instructions,
            name: (*name).to_owned(),
            change: match (old, new) {
                (None, _) => Change::Added,
                (_, None) => Change::Removed,
                _ => Change::Updated,
            },
            from: None,
            to: None,
            note: Some(if *name == "session.md" {
                "The Kitchen's section of ~/.claude/CLAUDE.md and ~/.codex/AGENTS.md; what is around it stays.".into()
            } else {
                "Part of the instructions of a Box that cannot push.".into()
            }),
            link: None,
            changelog: detail.then(|| Changelog::Files {
                files: vec![file_change(name, old, new.map(|file| file.bytes), blobs, true)],
            }),
        });
    }
    let script = |path: &str| is_script(path);
    let mut changed = Vec::new();
    for (path, file) in files.iter().filter(|(path, _)| script(path)) {
        let old = state.sent.get(path).map(String::as_str);
        if old != Some(file.digest.as_str()) {
            changed.push(file_change(path, old, Some(file.bytes), blobs, false));
        }
    }
    for (path, digest) in state
        .sent
        .iter()
        .filter(|(path, _)| script(path) && !files.contains_key(*path))
    {
        changed.push(file_change(path, Some(digest), None, blobs, false));
    }
    if !changed.is_empty() {
        entries.push(Entry {
            group: Group::Instructions,
            name: BOX_SCRIPTS.into(),
            change: Change::Updated,
            from: None,
            to: None,
            note: Some(format!(
                "{} of the Kitchen's own files under ~/.kitchen-setup/box: {}.",
                changed.len(),
                join(
                    &changed
                        .iter()
                        .map(|file| file.path.as_str())
                        .take(6)
                        .collect::<Vec<_>>()
                ) + if changed.len() > 6 { " and more" } else { "" }
            )),
            link: None,
            changelog: detail.then_some(Changelog::Files { files: changed }),
        });
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mise_s_locks_skills_instructions_and_pins_are_no_box_scripts() {
        assert!(is_script("box.sh") && is_script("bin/agy"));
        for path in [
            ".mise/locks/npm-t3/0.1.17/package.json",
            "skills/quiet-wait/SKILL.md",
            "session.md",
            "mise.toml",
        ] {
            assert!(!is_script(path), "{path}");
        }
    }

    fn state_with(tools: &[(&str, &str)], t3_running: Option<&str>) -> BoxState {
        let mut state: BoxState = serde_json::from_value(serde_json::json!({})).unwrap();
        state.tools = Some(tools.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect());
        state.t3_running = t3_running.map(str::to_owned);
        state
    }

    fn known_with(codex: &[&str], t3: Option<&str>) -> Known {
        let mut known = Known::default();
        known.releases.insert(
            "openai/codex".into(),
            super::super::upstream::Releases {
                items: codex
                    .iter()
                    .map(|version| Release {
                        tag: format!("rust-v{version}"),
                        version: version.parse().unwrap(),
                        name: None,
                        url: String::new(),
                        published_at: None,
                        notes: String::new(),
                    })
                    .collect(),
                ..Default::default()
            },
        );
        if let Some(t3) = t3 {
            known.listed.insert(
                sources::T3_MISE.into(),
                super::super::upstream::Listed {
                    versions: vec![t3.parse().unwrap()],
                    ..Default::default()
                },
            );
        }
        known
    }

    fn tool(mise: &str) -> Tool {
        let lookup = match mise {
            sources::T3_MISE => sources::Lookup::Npm("t3".into()),
            _ => sources::Lookup::GitHub("openai/codex".into()),
        };
        Tool {
            mise: mise.into(),
            label: mise.into(),
            spec: "latest".into(),
            matching: None,
            repo: None,
            lookup,
        }
    }

    #[test]
    fn a_tool_goes_from_the_box_s_version_to_the_newest_release_and_says_when_none_is_known() {
        let state = state_with(&[("codex", "0.174.0")], None);
        let entry = tool_entry(
            &tool("codex"),
            Some(&state),
            &known_with(&["0.180.0", "0.174.0"], None),
            false,
        )
        .unwrap();
        assert_eq!(
            (entry.change, entry.from.as_deref(), entry.to.as_deref()),
            (Change::Updated, Some("0.174.0"), Some("0.180.0"))
        );
        let newer = state_with(&[("codex", "0.180.0")], None);
        assert!(tool_entry(&tool("codex"), Some(&newer), &known_with(&["0.180.0"], None), false).is_none());

        let unknown = tool_entry(&tool("codex"), Some(&state), &Known::default(), false).unwrap();
        assert_eq!((unknown.change, unknown.to.as_deref()), (Change::Unknown, None));
        assert_eq!(
            unknown.note.as_deref(),
            Some("No release is known (not looked up yet), so the Launch keeps 0.174.0.")
        );
        let missing = tool_entry(
            &tool("codex"),
            Some(&state_with(&[], None)),
            &known_with(&["0.180.0"], None),
            false,
        )
        .unwrap();
        assert_eq!(missing.change, Change::Added);
    }

    #[test]
    fn t3_goes_from_the_running_t3_and_the_note_says_update_t3_restarts_it() {
        let state = state_with(&[(sources::T3_MISE, "0.1.17")], Some("0.1.13"));
        let known = known_with(&[], Some("0.1.18"));
        let entry = tool_entry(&tool(sources::T3_MISE), Some(&state), &known, false).unwrap();
        assert_eq!(
            (entry.from.as_deref(), entry.to.as_deref()),
            (Some("0.1.13"), Some("0.1.18"))
        );
        let note = entry.note.unwrap();
        assert!(note.contains("leaves T3 0.1.13 running"), "{note}");
        assert!(
            note.contains("Update T3") && note.contains("ends every agent session"),
            "{note}"
        );
        assert!(
            note.contains("until then T3's unit starts T3 0.1.17, the one the Box's mise config names."),
            "{note}"
        );

        let same = state_with(&[(sources::T3_MISE, "0.1.13")], Some("0.1.13"));
        let note = tool_entry(&tool(sources::T3_MISE), Some(&same), &known, false)
            .unwrap()
            .note
            .unwrap();
        assert!(note.contains("until then T3's unit keeps starting 0.1.13."), "{note}");

        let running_newest = state_with(&[(sources::T3_MISE, "0.1.18")], Some("0.1.18"));
        assert!(tool_entry(&tool(sources::T3_MISE), Some(&running_newest), &known, false).is_none());
    }

    #[test]
    fn a_t3_that_keeps_an_older_codex_says_update_t3_restarts_it_also_on_the_newest_t3() {
        let known = known_with(&[], Some("0.1.17"));
        let mut state = state_with(&[(sources::T3_MISE, "0.1.17"), ("codex", "0.180.0")], Some("0.1.17"));
        state.t3_agents = Some(BTreeMap::from([("codex".into(), "0.174.0".into())]));
        let entry = tool_entry(&tool(sources::T3_MISE), Some(&state), &known, false).unwrap();
        assert_eq!(
            entry.change,
            Change::Kept,
            "a relaunch leaves T3 running: nothing counts"
        );
        assert_eq!(
            (entry.from.as_deref(), entry.to.as_deref()),
            (Some("0.1.17"), Some("0.1.17"))
        );
        let note = entry.note.unwrap();
        assert!(
            note.starts_with("T3 0.1.17 runs with Codex 0.174.0, 0.180.0 is installed: Update T3"),
            "{note}"
        );
        assert!(
            note.contains("ends every agent session") && note.contains("only after the restart"),
            "{note}"
        );
        assert_eq!(
            build(Some(&state), &known, &Blobs::new(), false).count,
            entry_count_without_t3(&state, &known)
        );

        // An older T3 too: the T3 note says both.
        let mut older_t3 = state.clone();
        older_t3.t3_running = Some("0.1.13".into());
        let note = tool_entry(&tool(sources::T3_MISE), Some(&older_t3), &known, false)
            .unwrap()
            .note
            .unwrap();
        assert!(
            note.contains("restarts T3 onto 0.1.17") && note.contains("T3 0.1.13 runs with Codex 0.174.0"),
            "{note}"
        );

        // A T3 box.sh serve started keeps none, and one at the installed Codex is no restart.
        for agents in [BTreeMap::new(), BTreeMap::from([("codex".into(), "0.180.0".into())])] {
            state.t3_agents = Some(agents);
            assert!(tool_entry(&tool(sources::T3_MISE), Some(&state), &known, false).is_none());
        }
        state.t3_agents = None;
        assert!(
            tool_entry(&tool(sources::T3_MISE), Some(&state), &known, false).is_none(),
            "not said: no offer"
        );
    }

    fn entry_count_without_t3(state: &BoxState, known: &Known) -> usize {
        let mut without = state.clone();
        without.t3_agents = None;
        build(Some(&without), known, &Blobs::new(), false).count
    }

    #[test]
    fn every_pack_of_plugins_toml_is_in_the_preview_by_its_registry_name() {
        let built = build(None, &Known::default(), &Blobs::new(), false);
        let names: BTreeSet<&str> = built.entries.iter().map(|entry| entry.name.as_str()).collect();
        for pack in sources::pack_names() {
            assert!(names.contains(pack), "{pack} in {names:?}");
        }
    }

    #[test]
    fn a_choice_on_the_box_wins_over_the_default_and_an_unreadable_file_changes_nothing() {
        let choices = BTreeMap::from([("a".into(), Choice::Off), ("b".into(), Choice::On)]);
        let only = |names: &[&str]| Wanted {
            setup: Setup::Only(names.iter().map(|name| (*name).to_owned()).collect()),
            choices: choices.clone(),
        };
        assert_eq!(only(&["a", "b"]).of("a"), Want::Off(OffBy::ThisBox));
        assert_eq!(only(&["a", "b"]).of("b"), Want::On);
        assert_eq!(only(&[]).of("b"), Want::TurnedOn);
        assert_eq!(only(&[]).of("c"), Want::Off(OffBy::Repository));
        let all = Wanted {
            setup: Setup::All,
            choices: choices.clone(),
        };
        assert_eq!(
            (all.of("a"), all.of("b"), all.of("c")),
            (Want::Off(OffBy::ThisBox), Want::On, Want::On)
        );
        let unreadable = Wanted {
            setup: Setup::Unreadable,
            choices,
        };
        assert_eq!(unreadable.of("a"), Want::On);
    }
}
