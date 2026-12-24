//! Which T3 a Box runs, which it has installed, and the newest T3 a Launch installs (#574: the
//! upstream refresh's table, not a pin). A Launch leaves a T3 that answers running, so a Box can
//! have a newer T3 than the one it runs, until Update T3.

use serde::{Deserialize, Serialize};

use crate::actions::box_changes::latest;
use crate::actions::box_changes::state::OlderAgent;
use crate::actions::box_changes::upstream::Known;

/// `major.minor.patch`, the only form a stable release has. Anything else a Box prints is no version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Version(u32, u32, u32);

impl std::str::FromStr for Version {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parts: Option<Vec<u32>> = text.trim().split('.').map(|part| part.parse().ok()).collect();
        match parts.as_deref() {
            Some(&[major, minor, patch]) => Ok(Self(major, minor, patch)),
            _ => Err(format!("{text} is no version")),
        }
    }
}

impl TryFrom<String> for Version {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<Version> for String {
    fn from(Version(major, minor, patch): Version) -> Self {
        format!("{major}.{minor}.{patch}")
    }
}

/// What a Box said of its T3. `None` for what it could not say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    pub running: Option<Version>,
    pub installed: Option<Version>,
}

impl Versions {
    /// The JSON of `t3.sh`'s line `Versions: `.
    pub fn parse(json: &str) -> Self {
        let said: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        let version = |key: &str| said[key].as_str().and_then(|text| text.parse().ok());
        Self {
            running: version("running"),
            installed: version("installed"),
        }
    }
}

/// A Box's T3 versions as the Dashboard shows them.
#[derive(Debug, Serialize)]
pub struct Shown {
    #[serde(flatten)]
    versions: Versions,
    /// The version an update brings the Box to. `None` when it runs that one or a newer.
    update: Option<Version>,
    /// The agent CLIs the running T3 keeps older than the installed ones: Update T3 restarts T3 onto them also
    /// when `update` is `None`.
    agents: Vec<OlderAgent>,
}

impl Shown {
    /// `newest` is the T3 a Launch installs now ([`newest`]); `agents` what the Box's last state says
    /// ([`BoxState::t3_older_agents`](crate::actions::box_changes::state::BoxState::t3_older_agents)).
    pub fn new(versions: Versions, newest: Option<Version>, agents: Vec<OlderAgent>) -> Self {
        Self {
            versions,
            update: newest.filter(|newest| versions.running.is_some_and(|running| running < *newest)),
            agents: if versions.running.is_some() { agents } else { Vec::new() },
        }
    }
}

/// The newest T3 release the upstream refresh found, from its cache. `None` before it has asked.
pub async fn newest() -> laravel::Result<Option<Version>> {
    Ok(latest::newest_t3(&Known::of_tools().await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_is_offered_only_from_an_older_running_version_to_the_newest_release() {
        let newest = Version(0, 1, 18);
        let shown = |running, newest| {
            Shown::new(
                Versions {
                    running,
                    installed: Some(Version(0, 1, 18)),
                },
                newest,
                Vec::new(),
            )
            .update
        };
        assert_eq!(shown(Some(Version(0, 0, 9)), Some(newest)), Some(newest));
        assert_eq!(shown(Some(newest), Some(newest)), None);
        assert_eq!(shown(Some(Version(0, 1, 19)), Some(newest)), None);
        assert_eq!(shown(None, Some(newest)), None);
        assert_eq!(shown(Some(Version(0, 0, 9)), None), None, "no release known: no offer");
    }

    #[test]
    fn an_older_agent_cli_is_shown_beside_the_newest_t3_and_only_for_a_t3_that_runs() {
        let codex = OlderAgent {
            name: "Codex".into(),
            running: "0.174.0".into(),
            installed: "0.180.0".into(),
        };
        let newest = Version(0, 1, 17);
        let running = Versions {
            running: Some(newest),
            installed: Some(newest),
        };
        let shown = Shown::new(running, Some(newest), vec![codex.clone()]);
        assert_eq!((shown.update, shown.agents), (None, vec![codex.clone()]));
        assert!(
            Shown::new(Versions::default(), Some(newest), vec![codex])
                .agents
                .is_empty()
        );
    }

    #[test]
    fn versions_compare_as_numbers_and_an_unreadable_one_is_none() {
        let versions = Versions::parse(r#"{"running":"0.1.9","installed":"0.1.13"}"#);
        assert!(versions.running < versions.installed);
        for json in ["", "broken", "{}", r#"{"running":"","installed":"0.1.18-nightly.1"}"#] {
            assert_eq!(Versions::parse(json), Versions::default(), "{json}");
        }
    }
}
