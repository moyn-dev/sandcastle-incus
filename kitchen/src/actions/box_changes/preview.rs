//! What a relaunch would change on a Box: each part of the Box (`Part`), what it has now and what
//! this Kitchen's Launch would give it, decided the way `box.sh` decides it. A pure function of
//! the Box's state, what GitHub said (`upstream::Known`) and the file contents the Kitchen keeps,
//! so the card, the preview, `sc` and MCP give one answer.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::diff;
use super::sources::{self, Plugin, SkillSet, Tool};
use super::state::{BoxState, Harness};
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

/// The value of a part, as the history compares it before and after a Launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartChange {
    pub group: Group,
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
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
    let wanted = state.map(wanted_plugins).unwrap_or(Wanted::All);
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
        note: Some(match &wanted {
            Wanted::Unreadable => format!("{SETUP_NOTE} The Box's copy from the last Launch could not be read."),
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

fn harness_list(harnesses: &[Harness]) -> String {
    join(&harnesses.iter().map(|h| h.label()).collect::<Vec<_>>())
}

/// Whether a mise version satisfies a pin: the same, or within it (`24` holds `24.23.0`).
fn satisfies(have: &str, pin: &str) -> bool {
    have == pin || have.starts_with(&format!("{pin}."))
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
    let mut entry = Entry {
        group: Group::Tools,
        name: tool.label.clone(),
        change: Change::Updated,
        from: have.map(str::to_owned),
        to: Some(tool.pin.clone()),
        note: None,
        link: sources::tool_link(tool, &tool.pin),
        changelog: None,
    };
    let is_t3 = tool.mise == "npm:t3";
    let running = state.and_then(|state| state.t3_running.as_deref());
    match (tools, have) {
        (None, _) => {
            entry.change = Change::Unknown;
            entry.note = Some(match state {
                Some(_) => "mise did not say which version the Box has.".into(),
                None => "Not known what the Box has.".into(),
            });
            return Some(entry);
        }
        (Some(_), None) => entry.change = Change::Added,
        (Some(_), Some(have)) if satisfies(have, &tool.pin) => {
            let stale_t3 = is_t3 && running.is_some_and(|running| !satisfies(running, &tool.pin));
            if !stale_t3 {
                return None;
            }
            entry.from = running.map(str::to_owned);
            entry.note = Some(format!(
                "Installed, but T3 {} still runs. Update T3 restarts it, which ends every agent session on the Box.",
                running.unwrap_or_default()
            ));
        }
        (Some(_), Some(_)) => {}
    }
    if is_t3 && entry.note.is_none() {
        entry.note = Some(match running {
            Some(running) => format!(
                "Launch again installs it and leaves T3 {running} running. Update T3 also restarts T3, which ends every agent session on the Box."
            ),
            None => "Launch again installs it; T3 starts with it when it does not answer.".into(),
        });
    }
    if detail && let Some(repo) = &tool.repo {
        entry.changelog = releases(known, repo, entry.from.as_deref(), &tool.pin);
    }
    Some(entry)
}

enum Wanted {
    All,
    Only(BTreeSet<String>),
    Unreadable,
}

impl Wanted {
    fn wants(&self, name: &str) -> bool {
        match self {
            Self::All | Self::Unreadable => true,
            Self::Only(names) => names.contains(name),
        }
    }
}

fn wanted_plugins(state: &BoxState) -> Wanted {
    let Some(text) = &state.setup else {
        return Wanted::All;
    };
    match KitchenSetup::parse_branch(text) {
        Ok(read) => match read.setup.plugins {
            None => Wanted::All,
            Some(names) => Wanted::Only(names.into_iter().collect()),
        },
        Err(_) => Wanted::Unreadable,
    }
}

const OFF: &str = "kitchen-setup.toml's [agents] plugins leaves it out";

/// The versions per harness, as one phrase: `1.0.1`, or `1.0.0 (Claude Code), 1.0.1 (agy)`.
fn versions_phrase(versions: &[(Harness, Option<String>)]) -> Option<String> {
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
    let versions: Vec<(Harness, Option<String>)> = Harness::ALL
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
        .collect();
    if versions.is_empty() {
        return None;
    }
    entry.from = versions_phrase(&versions);
    let installed: Vec<Harness> = versions.iter().filter(|(_, v)| v.is_some()).map(|(h, _)| *h).collect();
    if !wanted.wants(&plugin.name) {
        entry.to = None;
        if installed.is_empty() {
            entry.change = Change::Off;
            entry.note = Some(format!("Off: {OFF}."));
        } else {
            entry.change = Change::Removed;
            entry.note = Some(format!("Removed from {}: {OFF}.", harness_list(&installed)));
        }
        return Some(entry);
    }
    let Some(latest) = latest else {
        entry.note = Some(format!(
            "The newest release could not be read from GitHub ({}); the Launch installs the newest it finds.",
            known
                .releases
                .get(&plugin.repo)
                .and_then(|r| r.error.clone())
                .unwrap_or_else(|| "not asked yet".into())
        ));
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
    entry.note = Some(format!("For {}.", harness_list(&behind)));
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

fn short(commit: &str) -> String {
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
    let present: Vec<Harness> = Harness::ALL.into_iter().filter(|h| state.has(*h)).collect();
    if present.is_empty() {
        return None;
    }
    let commits: Vec<(Harness, Option<String>)> = present
        .iter()
        .map(|h| {
            (
                *h,
                sources::set_commit(&state.records, *h, &set.name).map(str::to_owned),
            )
        })
        .collect();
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
    if !wanted.wants(&set.name) {
        entry.to = None;
        if given.is_empty() {
            entry.change = Change::Off;
            entry.note = Some(format!("Off: {OFF}."));
        } else {
            entry.change = Change::Removed;
            entry.note = Some(
                [Some(format!("Removed from {}: {OFF}.", harness_list(&given))), kept]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        return Some(entry);
    }
    let Some(head) = head else {
        entry.note =
            Some("The head of its branch could not be read from GitHub; the Launch copies whatever is newest.".into());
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
    entry.note = Some(
        [Some(format!("For {}.", harness_list(&behind))), kept]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
    );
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
fn is_script(path: &str) -> bool {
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

/// Each part of a state with the value the history compares, by group and name.
pub fn parts(state: &BoxState) -> BTreeMap<(Group, String), String> {
    let mut parts = BTreeMap::new();
    if let Some(tools) = &state.tools {
        for tool in sources::tools() {
            if let Some(version) = tools.get(&tool.mise) {
                parts.insert((Group::Tools, tool.label.clone()), version.clone());
            }
        }
    }
    if let Some(running) = &state.t3_running {
        parts.insert((Group::Tools, "T3 (running)".into()), running.clone());
    }
    for plugin in sources::plugins() {
        let versions: Vec<(Harness, Option<String>)> = Harness::ALL
            .into_iter()
            .filter(|h| state.has(*h))
            .map(|h| {
                let version = match h {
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
                (h, version)
            })
            .collect();
        if let Some(phrase) = versions_phrase(&versions) {
            parts.insert((Group::SkillPacks, plugin.name.clone()), phrase);
        }
    }
    for set in sources::skill_sets() {
        let commits: Vec<(Harness, Option<String>)> = Harness::ALL
            .into_iter()
            .filter(|h| state.has(*h))
            .map(|h| (h, sources::set_commit(&state.records, h, &set.name).map(short)))
            .collect();
        if let Some(phrase) = versions_phrase(&commits) {
            parts.insert((Group::SkillPacks, set.name.clone()), phrase);
        }
    }
    let mut skills: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for copies in state.skills.values() {
        for (name, copy) in copies {
            skills
                .entry(name)
                .or_default()
                .extend(copy.files.values().map(String::as_str));
        }
    }
    for (name, digests) in skills {
        parts.insert((Group::KitchenSkills, name.to_owned()), digest_of(&digests));
    }
    for name in INSTRUCTIONS {
        if let Some(digest) = state.sent.get(*name) {
            parts.insert((Group::Instructions, (*name).to_owned()), short(digest));
        }
    }
    let scripts: Vec<&str> = state
        .sent
        .iter()
        .filter(|(path, _)| is_script(path))
        .flat_map(|(path, digest)| [path.as_str(), digest.as_str()])
        .collect();
    if !scripts.is_empty() {
        parts.insert((Group::Instructions, BOX_SCRIPTS.into()), digest_of(&scripts));
    }
    parts
}

fn digest_of(words: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut sha = Sha256::new();
    for word in words {
        sha.update(word.as_bytes());
        sha.update(b"\0");
    }
    super::state::hex(&sha.finalize()[..4])
}

/// What changed between two states, part by part.
pub fn changes(before: Option<&BoxState>, after: &BoxState) -> Vec<PartChange> {
    let before = before.map(parts).unwrap_or_default();
    let after = parts(after);
    let keys: BTreeSet<&(Group, String)> = before.keys().chain(after.keys()).collect();
    keys.into_iter()
        .filter_map(|key| {
            let (from, to) = (before.get(key), after.get(key));
            (from != to).then(|| PartChange {
                group: key.0,
                name: key.1.clone(),
                from: from.cloned(),
                to: to.cloned(),
            })
        })
        .collect()
}

/// What the preview at a Launch's start expected to change.
pub fn expected(built: &Built) -> Vec<PartChange> {
    built
        .entries
        .iter()
        .filter(|entry| entry.change.counts())
        .map(|entry| PartChange {
            group: entry.group,
            name: entry.name.clone(),
            from: entry.from.clone(),
            to: entry.to.clone(),
        })
        .collect()
}

/// Where the result differs from the preview: a part it expected to change that did not, or did
/// to another version, and a part that changed unexpected. `T3 (running)` is the restart's.
/// Whether a part ended at the version the preview expected. A tool's pin may be a prefix, as
/// node's "24" is of "24.1.0"; a pack on several harnesses must have it on each.
fn reached(group: Group, expected: &str, got: &str) -> bool {
    got == expected || (group == Group::Tools && got.starts_with(&format!("{expected}.")))
}

pub fn differences(expected: &[PartChange], changes: &[PartChange]) -> Vec<Difference> {
    let mut found = Vec::new();
    for want in expected {
        match changes
            .iter()
            .find(|change| change.group == want.group && change.name == want.name)
        {
            None => found.push(Difference {
                group: want.group,
                name: want.name.clone(),
                expected: want.to.clone().or_else(|| Some("a change".into())),
                got: None,
            }),
            Some(change)
                if matches!(want.group, Group::Tools | Group::SkillPacks)
                    && want.to.is_some()
                    && change
                        .to
                        .as_deref()
                        .is_some_and(|to| !reached(want.group, want.to.as_deref().unwrap_or_default(), to)) =>
            {
                found.push(Difference {
                    group: want.group,
                    name: want.name.clone(),
                    expected: want.to.clone(),
                    got: change.to.clone(),
                });
            }
            Some(_) => {}
        }
    }
    for change in changes {
        let expected = expected
            .iter()
            .any(|want| want.group == change.group && want.name == change.name)
            || (change.name == "T3 (running)" && expected.iter().any(|want| want.name == "T3"));
        if !expected {
            found.push(Difference {
                group: change.group,
                name: change.name.clone(),
                expected: None,
                got: change.to.clone().or_else(|| Some("removed".into())),
            });
        }
    }
    found
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Difference {
    pub group: Group,
    pub name: String,
    /// What the preview expected; `None` when it expected no change.
    pub expected: Option<String>,
    /// What the Box has after the Launch; `None` when the part did not change.
    pub got: Option<String>,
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
}
