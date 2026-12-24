//! What this Kitchen's Launch installs, read from the Box files built into it: the tools of
//! `box/mise.toml` with the version line each may move in, the plugins and skill sets of
//! `box/plugins.toml`, where each one's newest release is looked up and where its changelog is.
//! One registry, so the preview, the refresh, the history and `latest.tsv` name a part the same way.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use super::state::{Harness, Observed};
use crate::actions::launch;

/// A tool of `box/mise.toml`.
#[derive(Debug, Clone)]
pub struct Tool {
    /// mise's name, as `mise current` prints it.
    pub mise: String,
    pub label: String,
    /// What `mise.toml` asks for: `latest`, or a version line such as Node's `24`.
    pub spec: String,
    /// mise's `matching`: a GitHub release counts only with an asset whose name holds it.
    pub matching: Option<String>,
    /// The GitHub repository whose releases are its changelog.
    pub repo: Option<String>,
    /// Where the newest release is looked up.
    pub lookup: Lookup,
}

/// Where a tool's newest stable release is known from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// The repository's GitHub releases: no prerelease, no semver pre-release.
    GitHub(String),
    /// The npm registry's `dist-tags.latest` of the package.
    Npm(String),
    /// `nodejs.org/dist/index.json`.
    Node,
    /// 1Password's update endpoint for its CLI.
    OnePassword,
    /// Nowhere this Kitchen knows.
    Nowhere,
}

impl Tool {
    /// Whether a version is in the line `mise.toml` asks for: any for `latest`, else the same or
    /// within it (`24` holds `24.23.0`).
    pub fn admits(&self, version: &str) -> bool {
        self.spec == "latest" || version == self.spec || version.starts_with(&format!("{}.", self.spec))
    }
}

/// An agent plugin of `box/plugins.toml`, in Claude Code, Codex and agy.
#[derive(Debug, Clone)]
pub struct Plugin {
    pub name: String,
    /// `plugin@marketplace`, as Claude Code names it.
    pub id: String,
    pub repo: String,
}

impl Plugin {
    /// Codex's cache names it `marketplace/plugin`.
    pub fn codex_key(&self) -> String {
        let (plugin, market) = self.id.split_once('@').unwrap_or((&self.id, ""));
        format!("{market}/{plugin}")
    }
}

/// A set of skills of `box/plugins.toml`, copied at the head of its branch.
#[derive(Debug, Clone)]
pub struct SkillSet {
    pub name: String,
    pub repo: String,
    pub branch: String,
}

pub enum Upstream {
    Releases(&'static str),
    Branch(&'static str, &'static str),
    /// A tool whose releases are not on GitHub: npm, Node, 1Password.
    Versions(&'static Tool),
}

struct Registry {
    tools: Vec<Tool>,
    plugins: Vec<Plugin>,
    sets: Vec<SkillSet>,
}

/// T3 as mise names it, and as the preview and the history name it.
pub const T3_MISE: &str = "npm:t3";
pub const T3_LABEL: &str = "T3";

/// Names and changelogs of the tools whose mise name says neither.
const KNOWN_TOOLS: &[(&str, &str, Option<&str>)] = &[
    ("claude", "Claude Code", Some("anthropics/claude-code")),
    ("codex", "Codex", Some("openai/codex")),
    ("gh", "gh", Some("cli/cli")),
    (T3_MISE, T3_LABEL, Some("pingdotgg/t3code")),
    ("node", "Node", None),
    ("aqua:1password/cli", "1Password CLI", None),
    ("aqua:herdrdev/herdr", "herdr", Some("herdrdev/herdr")),
    ("github:moyn-dev/homebrew-jot", "jot", Some("moyn-dev/homebrew-jot")),
    (
        "github:superradcompany/microsandbox",
        "msb",
        Some("superradcompany/microsandbox"),
    ),
    (
        "github:google-antigravity/antigravity-cli",
        "agy",
        Some("google-antigravity/antigravity-cli"),
    ),
    (
        "github:moyn-dev/sandcastle-incus",
        "sc",
        Some("moyn-dev/sandcastle-incus"),
    ),
];

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| Registry {
    tools: read_tools(launch::box_file("box/mise.toml").unwrap_or_default()),
    plugins: read_plugins(launch::box_file("box/plugins.toml").unwrap_or_default()).0,
    sets: read_plugins(launch::box_file("box/plugins.toml").unwrap_or_default()).1,
});

pub fn tools() -> &'static [Tool] {
    &REGISTRY.tools
}

pub fn plugins() -> &'static [Plugin] {
    &REGISTRY.plugins
}

pub fn skill_sets() -> &'static [SkillSet] {
    &REGISTRY.sets
}

/// Every skill pack this Kitchen knows: the plugins and the skill sets of `plugins.toml`.
pub fn pack_names() -> impl Iterator<Item = &'static str> {
    plugins()
        .iter()
        .map(|plugin| plugin.name.as_str())
        .chain(skill_sets().iter().map(|set| set.name.as_str()))
}

/// Every repository the refresh asks about, once.
pub fn upstreams() -> Vec<Upstream> {
    let mut seen = BTreeSet::new();
    let mut all = Vec::new();
    let releases = tools()
        .iter()
        .filter_map(|tool| match &tool.lookup {
            Lookup::GitHub(repo) => Some(repo.as_str()),
            _ => tool.repo.as_deref(),
        })
        .chain(plugins().iter().map(|plugin| plugin.repo.as_str()));
    for repo in releases {
        if seen.insert(repo) {
            all.push(Upstream::Releases(repo));
        }
    }
    for set in skill_sets() {
        all.push(Upstream::Branch(&set.repo, &set.branch));
    }
    for tool in tools() {
        if matches!(tool.lookup, Lookup::Npm(_) | Lookup::Node | Lookup::OnePassword) {
            all.push(Upstream::Versions(tool));
        }
    }
    all
}

/// The `matching` of the tools whose releases a repository's are, when one has it.
pub fn matching(repo: &str) -> Option<&'static str> {
    tools()
        .iter()
        .find(|tool| tool.lookup == Lookup::GitHub(repo.to_owned()))
        .and_then(|tool| tool.matching.as_deref())
}

/// The commits of the skill sets of this repository that Boxes have, for the commits between
/// each and the branch's head.
pub fn commits_on_boxes(states: &[&Observed], repo: &str) -> BTreeSet<String> {
    let mut commits = BTreeSet::new();
    for set in skill_sets().iter().filter(|set| set.repo == repo) {
        for observed in states {
            for harness in Harness::ALL {
                if let Some(commit) = set_commit(&observed.state.records, harness, &set.name) {
                    commits.insert(commit.to_owned());
                }
            }
        }
    }
    commits
}

/// The commit of a skill set a harness was last given, from `~/.kitchen-setup/plugins/<harness>-<set>`.
pub fn set_commit<'a>(
    records: &'a std::collections::BTreeMap<String, String>,
    harness: Harness,
    set: &str,
) -> Option<&'a str> {
    let name = format!("{}-{set}", harness_word(harness));
    records
        .get(&name)
        .map(String::as_str)
        .filter(|commit| super::upstream::is_commit(commit))
}

pub fn harness_word(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => "claude",
        Harness::Codex => "codex",
        Harness::Agy => "agy",
    }
}

fn read_tools(text: &str) -> Vec<Tool> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(tools) = table.get("tools").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    tools
        .iter()
        .filter_map(|(name, value)| {
            let (spec, matching) = match value {
                toml::Value::String(spec) => (spec.clone(), None),
                toml::Value::Table(table) => (
                    table.get("version")?.as_str()?.to_owned(),
                    table.get("matching").and_then(toml::Value::as_str).map(str::to_owned),
                ),
                _ => return None,
            };
            let known = KNOWN_TOOLS.iter().find(|(mise, _, _)| mise == name);
            let from_name = name
                .strip_prefix("github:")
                .or_else(|| name.strip_prefix("aqua:"))
                .map(str::to_owned);
            let repo = known.map_or(from_name, |(_, _, repo)| repo.map(str::to_owned));
            let lookup = match (name.as_str(), name.strip_prefix("npm:"), &repo) {
                ("node", _, _) => Lookup::Node,
                ("aqua:1password/cli", _, _) => Lookup::OnePassword,
                (_, Some(package), _) => Lookup::Npm(package.to_owned()),
                (_, None, Some(repo)) => Lookup::GitHub(repo.clone()),
                (_, None, None) => Lookup::Nowhere,
            };
            Some(Tool {
                label: known.map_or_else(
                    || name.rsplit(['/', ':']).next().unwrap_or(name).to_owned(),
                    |(_, label, _)| (*label).to_owned(),
                ),
                repo,
                mise: name.clone(),
                spec,
                matching,
                lookup,
            })
        })
        .collect()
}

fn read_plugins(text: &str) -> (Vec<Plugin>, Vec<SkillSet>) {
    let Ok(table) = text.parse::<toml::Table>() else {
        return (Vec::new(), Vec::new());
    };
    let mut plugins = Vec::new();
    let mut sets = Vec::new();
    for (name, entry) in &table {
        let field = |key: &str| entry.get(key).and_then(toml::Value::as_str).map(str::to_owned);
        if let (Some(repo), Some(id)) = (field("marketplace"), field("plugin")) {
            plugins.push(Plugin {
                name: name.clone(),
                id,
                repo,
            });
        } else if let (Some(repo), Some(branch)) = (field("skills"), field("branch")) {
            sets.push(SkillSet {
                name: name.clone(),
                repo,
                branch,
            });
        }
    }
    (plugins, sets)
}

/// The link of a tool's version when its changelog is not on GitHub.
pub fn tool_link(tool: &Tool, version: &str) -> Option<String> {
    match (&tool.repo, tool.mise.as_str()) {
        (Some(repo), _) => Some(format!("https://github.com/{repo}/releases")),
        (None, "node") => Some(format!("https://github.com/nodejs/node/releases/tag/v{version}")),
        (None, "aqua:1password/cli") => Some("https://app-updates.agilebits.com/product_history/CLI2".to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_kitchen_pins_tools_and_names_its_plugins_and_skill_sets() {
        let t3 = tools().iter().find(|tool| tool.mise == "npm:t3").unwrap();
        assert_eq!(t3.label, "T3");
        assert_eq!(t3.repo.as_deref(), Some("pingdotgg/t3code"));
        let agy = tools()
            .iter()
            .find(|tool| tool.mise == "github:google-antigravity/antigravity-cli")
            .unwrap();
        assert_eq!(agy.label, "agy");
        assert_eq!(agy.lookup, Lookup::GitHub("google-antigravity/antigravity-cli".into()));
        assert_eq!(t3.lookup, Lookup::Npm("t3".into()));
        let pstack = plugins().iter().find(|plugin| plugin.name == "pstack").unwrap();
        assert_eq!(pstack.codex_key(), "pstack-claude/pstack");
        assert!(
            skill_sets()
                .iter()
                .any(|set| set.name == "tstack" && set.branch == "main")
        );
    }

    #[test]
    fn each_tool_is_looked_up_where_its_releases_are_and_moves_in_its_line() {
        let tools = read_tools(
            "[tools]\ncodex = \"latest\"\nnode = \"24\"\n\"npm:t3\" = \"latest\"\n\
             \"aqua:1password/cli\" = \"latest\"\n\"aqua:herdrdev/herdr\" = \"latest\"\n\
             \"github:moyn-dev/sandcastle-incus\" = { version = \"latest\", matching = \"sandcastle\" }\n",
        );
        let tool = |name: &str| tools.iter().find(|tool| tool.mise == name).unwrap();
        assert_eq!(tool("codex").lookup, Lookup::GitHub("openai/codex".into()));
        assert_eq!(tool("node").lookup, Lookup::Node);
        assert_eq!(tool("npm:t3").lookup, Lookup::Npm("t3".into()));
        assert_eq!(tool("aqua:1password/cli").lookup, Lookup::OnePassword);
        assert_eq!(
            tool("aqua:herdrdev/herdr").lookup,
            Lookup::GitHub("herdrdev/herdr".into())
        );
        assert_eq!(tool("aqua:herdrdev/herdr").label, "herdr");
        let sc = tool("github:moyn-dev/sandcastle-incus");
        assert_eq!(sc.matching.as_deref(), Some("sandcastle"));
        assert!(tool("node").admits("24.24.0") && !tool("node").admits("25.0.0") && !tool("node").admits("240.1.0"));
        assert!(tool("codex").admits("0.180.0"));
    }

    #[test]
    fn a_plugin_added_to_plugins_toml_is_one_more_pack_with_no_name_of_its_own_here() {
        let (plugins, sets) = read_plugins(
            "[pstack]\nmarketplace = \"a/b\"\nplugin = \"pstack@b\"\n\n\
             [ponytail]\nmarketplace = \"DietrichGebert/ponytail\"\nversion = \"5.4.0\"\n\
             plugin = \"ponytail@ponytail\"\ntag_prefix = \"v\"\nagy = \"git\"\ncodex = \"local\"\n\n\
             [tstack]\nskills = \"t3dotgg/tstack\"\nbranch = \"main\"\n",
        );
        let ponytail = plugins.iter().find(|plugin| plugin.name == "ponytail").unwrap();
        assert_eq!(ponytail.repo, "DietrichGebert/ponytail");
        assert_eq!(ponytail.codex_key(), "ponytail/ponytail");
        assert_eq!(plugins.len(), 2);
        assert_eq!(sets.len(), 1);
    }
}
