//! The newest stable release of every tool of `box/mise.toml`, as the upstream refresh last found
//! it (#574). A Launch sends it to the Box as `latest.tsv`, and the Box installs what it names; the
//! preview's "to" and the Dashboard's T3 update read the same table, so they say what a Launch
//! installs. No Box asks anyone for a version.

use super::sources::{self, Lookup, Tool};
use super::upstream::Known;
use crate::actions::t3_version::Version;

/// What the table knows of one tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Newest {
    Release(Version),
    /// No release is known, and why.
    Unknown(String),
}

/// Every tool of `box/mise.toml` by its mise name, with its newest release, in the file's order.
pub struct Table(Vec<(String, Newest)>);

impl Table {
    /// From the refresh's cache; asks no one.
    pub async fn read() -> laravel::Result<Self> {
        Ok(Self::of(&Known::of_tools().await?))
    }

    pub fn of(known: &Known) -> Self {
        Self::of_tools(sources::tools(), known)
    }

    fn of_tools(tools: &[Tool], known: &Known) -> Self {
        Self(
            tools
                .iter()
                .map(|tool| (tool.mise.clone(), newest(tool, known)))
                .collect(),
        )
    }

    pub fn get(&self, mise: &str) -> Option<&Newest> {
        self.0.iter().find(|(name, _)| name == mise).map(|(_, newest)| newest)
    }

    /// `latest.tsv`: `<mise name>\t<version>`, or `<mise name>\t-\t<reason>`, one line per tool.
    pub fn render(&self) -> String {
        self.0
            .iter()
            .map(|(mise, newest)| match newest {
                Newest::Release(version) => format!("{mise}\t{}\n", String::from(*version)),
                Newest::Unknown(why) => format!("{mise}\t-\t{}\n", one_line(why)),
            })
            .collect()
    }
}

/// The newest stable release of a tool inside the line `mise.toml` asks for. A lookup that failed
/// still counts with the versions it found the time before.
pub fn newest(tool: &Tool, known: &Known) -> Newest {
    let (versions, error): (Vec<Version>, Option<&str>) = match &tool.lookup {
        Lookup::GitHub(repo) => match known.releases.get(repo) {
            Some(releases) => (
                releases.items.iter().map(|release| release.version).collect(),
                releases.error.as_deref(),
            ),
            None => return Newest::Unknown(NOT_YET.into()),
        },
        Lookup::Npm(_) | Lookup::Node | Lookup::OnePassword => match known.listed.get(&tool.mise) {
            Some(listed) => (listed.versions.clone(), listed.error.as_deref()),
            None => return Newest::Unknown(NOT_YET.into()),
        },
        Lookup::Nowhere => return Newest::Unknown("this Kitchen knows nowhere to look its releases up".into()),
    };
    let found = versions
        .into_iter()
        .filter(|version| tool.admits(&String::from(*version)))
        .max();
    match (found, error) {
        (Some(version), _) => Newest::Release(version),
        (None, Some(error)) => Newest::Unknown(format!("the release lookup failed: {error}")),
        (None, None) if tool.spec == "latest" => Newest::Unknown("no stable release is listed".into()),
        (None, None) => Newest::Unknown(format!("no stable release of {} is listed", tool.spec)),
    }
}

/// T3's newest release, when one is known.
pub fn newest_t3(known: &Known) -> Option<Version> {
    let t3 = sources::tools().iter().find(|tool| tool.mise == sources::T3_MISE)?;
    match newest(t3, known) {
        Newest::Release(version) => Some(version),
        Newest::Unknown(_) => None,
    }
}

const NOT_YET: &str = "not looked up yet";

fn one_line(text: &str) -> String {
    text.split(['\t', '\n', '\r']).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::super::upstream::{Listed, Release, Releases};
    use super::*;

    fn tool(mise: &str, spec: &str, lookup: Lookup) -> Tool {
        Tool {
            mise: mise.into(),
            label: mise.into(),
            spec: spec.into(),
            matching: None,
            repo: None,
            lookup,
        }
    }

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    fn releases(versions: &[&str], error: Option<&str>) -> Releases {
        Releases {
            error: error.map(str::to_owned),
            items: versions
                .iter()
                .map(|version| Release {
                    tag: format!("v{version}"),
                    version: v(version),
                    name: None,
                    url: String::new(),
                    published_at: None,
                    notes: String::new(),
                })
                .collect(),
            ..Releases::default()
        }
    }

    #[test]
    fn the_newest_release_inside_the_line_counts_and_a_failed_lookup_keeps_the_last_found() {
        let codex = tool("codex", "latest", Lookup::GitHub("openai/codex".into()));
        let node = tool("node", "24", Lookup::Node);
        let mut known = Known::default();
        assert_eq!(newest(&codex, &known), Newest::Unknown("not looked up yet".into()));
        known.releases.insert(
            "openai/codex".into(),
            releases(&["0.174.0", "0.180.0", "0.177.3"], None),
        );
        known.listed.insert(
            "node".into(),
            Listed {
                versions: vec![v("25.2.0"), v("24.24.0"), v("24.9.0"), v("22.20.0")],
                ..Listed::default()
            },
        );
        assert_eq!(newest(&codex, &known), Newest::Release(v("0.180.0")));
        assert_eq!(
            newest(&node, &known),
            Newest::Release(v("24.24.0")),
            "a new major is a change in the repository"
        );

        known.releases.insert(
            "openai/codex".into(),
            releases(&["0.180.0"], Some("GitHub answered HTTP 502")),
        );
        assert_eq!(newest(&codex, &known), Newest::Release(v("0.180.0")));
        known
            .releases
            .insert("openai/codex".into(), releases(&[], Some("GitHub answered HTTP 502")));
        assert_eq!(
            newest(&codex, &known),
            Newest::Unknown("the release lookup failed: GitHub answered HTTP 502".into())
        );
        let node_26 = tool("node", "26", Lookup::Node);
        assert_eq!(
            newest(&node_26, &known),
            Newest::Unknown("no stable release of 26 is listed".into())
        );
    }

    #[test]
    fn the_table_has_one_line_per_tool_with_a_version_or_a_reason() {
        let mut known = Known::default();
        known.listed.insert(
            "npm:t3".into(),
            Listed {
                versions: vec![v("0.1.18")],
                ..Listed::default()
            },
        );
        let tools = [
            tool("codex", "latest", Lookup::GitHub("openai/codex".into())),
            tool("npm:t3", "latest", Lookup::Npm("t3".into())),
            tool("aqua:x/y", "latest", Lookup::Nowhere),
        ];
        let table = Table::of_tools(&tools, &known);
        let text = table.render();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "codex\t-\tnot looked up yet",
                "npm:t3\t0.1.18",
                "aqua:x/y\t-\tthis Kitchen knows nowhere to look its releases up"
            ]
        );
        assert_eq!(Table::of(&known).render().lines().count(), sources::tools().len());
        for line in &lines {
            let fields: Vec<&str> = line.split('\t').collect();
            assert!(fields.len() == 2 || (fields.len() == 3 && fields[1] == "-"), "{line}");
        }
        assert_eq!(table.get("npm:t3"), Some(&Newest::Release(v("0.1.18"))));
        assert_eq!(one_line("a\tb\nc"), "a b c");
    }
}
