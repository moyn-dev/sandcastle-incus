//! Which T3 a Box runs, which it has installed, and which this Kitchen's Launch installs. A Launch
//! leaves a T3 that answers running, so a Box can have a newer T3 than the one it runs.

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::actions::launch;

/// `major.minor.patch`, the only form a Box's pin has. Anything else a Box prints is no version.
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
}

impl From<Versions> for Shown {
    fn from(versions: Versions) -> Self {
        Self {
            versions,
            update: PINNED.filter(|pinned| versions.running.is_some_and(|running| running < *pinned)),
        }
    }
}

/// The T3 that `images/box/mise.toml`, built into this Kitchen, pins.
static PINNED: LazyLock<Option<Version>> = LazyLock::new(|| {
    let pins: toml::Table = launch::box_file("box/mise.toml")?.parse().ok()?;
    pins.get("tools")?.get("npm:t3")?.as_str()?.parse().ok()
});

pub fn pinned() -> Option<Version> {
    *PINNED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_kitchen_pins_a_version_it_can_compare() {
        assert!(pinned().is_some());
    }

    #[test]
    fn an_update_is_offered_only_from_an_older_running_version() {
        let pinned = pinned().unwrap();
        let Version(major, minor, patch) = pinned;
        let shown = |running| {
            Shown::from(Versions {
                running,
                installed: Some(pinned),
            })
            .update
        };
        assert_eq!(shown(Some(Version(0, 0, 9))), Some(pinned));
        assert_eq!(shown(Some(pinned)), None);
        assert_eq!(shown(Some(Version(major, minor, patch + 1))), None);
        assert_eq!(shown(None), None);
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
