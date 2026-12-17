//! What a Box may ask for beyond its main token (#435): one more token, for one repository, with
//! permissions from [`GRANTABLE`]. A repository's default branch approves an ask in its
//! `kitchen-setup.toml` (`[[github.grants]]`); `images/box/kitchen.py` has the same table.
//!
//! Permissions are spelled `name:level` in the file, on the Box's command line and in the ask's
//! form, and are parsed here into [`GrantPermissions`] at each of those boundaries.

use std::collections::BTreeMap;
use std::fmt;

use crate::actions::github::Repository;
use crate::actions::launch::{SiblingName, python_repr};

/// A permission a grant may give. The order is [`GRANTABLE`]'s, which is how a list of them is
/// written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Grantable {
    Contents,
    PullRequests,
    Issues,
    Workflows,
    Actions,
    Checks,
    Statuses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Read,
    Write,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        match word {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            _ => None,
        }
    }
}

/// One row of [`GRANTABLE`].
#[derive(Debug)]
pub struct GrantableRow {
    pub permission: Grantable,
    /// GitHub's name of the permission.
    pub name: &'static str,
    pub levels: &'static [Level],
    /// What GitHub needs beside it, added to every grant and every ask that names it.
    pub implies: &'static [(Grantable, Level)],
}

const BOTH: &[Level] = &[Level::Read, Level::Write];

/// Every permission a grant may give. Anything else, such as `administration` or `secrets`, is
/// refused by name. `metadata: read` is added to every mint and is never written in a grant.
pub const GRANTABLE: &[GrantableRow] = &[
    GrantableRow {
        permission: Grantable::Contents,
        name: "contents",
        levels: BOTH,
        implies: &[],
    },
    GrantableRow {
        permission: Grantable::PullRequests,
        name: "pull_requests",
        levels: BOTH,
        implies: &[],
    },
    GrantableRow {
        permission: Grantable::Issues,
        name: "issues",
        levels: BOTH,
        implies: &[],
    },
    // GitHub refuses a push that changes a workflow without `workflows`, and the push needs
    // `contents: write` too.
    GrantableRow {
        permission: Grantable::Workflows,
        name: "workflows",
        levels: &[Level::Write],
        implies: &[(Grantable::Contents, Level::Write)],
    },
    GrantableRow {
        permission: Grantable::Actions,
        name: "actions",
        levels: BOTH,
        implies: &[],
    },
    GrantableRow {
        permission: Grantable::Checks,
        name: "checks",
        levels: BOTH,
        implies: &[],
    },
    GrantableRow {
        permission: Grantable::Statuses,
        name: "statuses",
        levels: BOTH,
        implies: &[],
    },
];

impl Grantable {
    fn row(self) -> &'static GrantableRow {
        GRANTABLE
            .iter()
            .find(|row| row.permission == self)
            .expect("every grantable permission has its row")
    }

    pub fn name(self) -> &'static str {
        self.row().name
    }
}

/// Why a `name:level` is not one a grant may give, in the words both readers of
/// `kitchen-setup.toml` and the ask's `400` use.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BadPermission {
    #[error("{} is not name:level, such as workflows:write", python_repr(.0))]
    NotNameLevel(String),
    #[error("{} names no permission a grant may give, which are {}", python_repr(.0), registry_names())]
    NotGrantable(String),
    #[error("{} is not a level of {}, which may be {}", python_repr(.written), .permission.name(), levels_of(.permission))]
    BadLevel { permission: Grantable, written: String },
    #[error("{} is named twice", .0.name())]
    Twice(Grantable),
}

fn registry_names() -> String {
    GRANTABLE.iter().map(|row| row.name).collect::<Vec<_>>().join(", ")
}

fn levels_of(permission: &Grantable) -> String {
    permission
        .row()
        .levels
        .iter()
        .map(|level| level.as_str())
        .collect::<Vec<_>>()
        .join(" or ")
}

/// Permissions of a grant or an ask, each at one level.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrantPermissions(BTreeMap<Grantable, Level>);

impl GrantPermissions {
    /// `name:level` words, each from [`GRANTABLE`] at one of its levels, no name twice.
    pub fn parse<'a>(words: impl IntoIterator<Item = &'a str>) -> Result<Self, BadPermission> {
        let mut permissions = BTreeMap::new();
        for word in words {
            let (permission, level) = parse_one(word)?;
            if permissions.insert(permission, level).is_some() {
                return Err(BadPermission::Twice(permission));
            }
        }

        Ok(Self(permissions))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// These and what they imply, each at the higher of the two levels.
    pub fn with_implied(&self) -> Self {
        let mut all = self.0.clone();
        for permission in self.0.keys() {
            for &(implied, level) in permission.row().implies {
                let held = all.entry(implied).or_insert(level);
                *held = (*held).max(level);
            }
        }

        Self(all)
    }

    /// Whether these give each of `asked` at its level or higher.
    pub fn covers(&self, asked: &Self) -> bool {
        asked
            .0
            .iter()
            .all(|(permission, level)| self.0.get(permission).is_some_and(|held| held >= level))
    }

    /// The highest level of any of them: what a person must have on the repository.
    pub fn highest(&self) -> Option<Level> {
        self.0.values().copied().max()
    }

    pub fn iter(&self) -> impl Iterator<Item = (Grantable, Level)> + '_ {
        self.0.iter().map(|(permission, level)| (*permission, *level))
    }

    /// What a mint asks GitHub for: these, and `metadata: read`, which GitHub requires.
    pub fn for_mint(&self) -> Vec<(&'static str, &'static str)> {
        self.iter()
            .map(|(permission, level)| (permission.name(), level.as_str()))
            .chain([("metadata", "read")])
            .collect()
    }
}

/// `contents:write workflows:write`: the words of the file, the form and the answer.
impl fmt::Display for GrantPermissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let words: Vec<String> = self
            .iter()
            .map(|(permission, level)| format!("{}:{}", permission.name(), level.as_str()))
            .collect();

        f.write_str(&words.join(" "))
    }
}

fn parse_one(word: &str) -> Result<(Grantable, Level), BadPermission> {
    let Some((name, level)) = word.split_once(':') else {
        return Err(BadPermission::NotNameLevel(word.to_owned()));
    };
    let Some(row) = GRANTABLE.iter().find(|row| row.name == name) else {
        return Err(BadPermission::NotGrantable(word.to_owned()));
    };
    match Level::parse(level).filter(|level| row.levels.contains(level)) {
        Some(level) => Ok((row.permission, level)),
        None => Err(BadPermission::BadLevel {
            permission: row.permission,
            written: word.to_owned(),
        }),
    }
}

/// The repository a grant or an ask is for: a name in the Box repository's owner, or
/// `owner/name`. Shown as it was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantTarget {
    Bare(SiblingName),
    Owned { owner: SiblingName, name: SiblingName },
}

impl GrantTarget {
    pub fn parse(written: &str) -> Option<Self> {
        match written.split_once('/') {
            Some((owner, name)) => Some(Self::Owned {
                owner: SiblingName::parse(owner)?,
                name: SiblingName::parse(name)?,
            }),
            None => Some(Self::Bare(SiblingName::parse(written)?)),
        }
    }

    /// The repository it names, for a Box whose repository's owner is `box_owner`.
    pub fn repository(&self, box_owner: &str) -> laravel::Result<Repository> {
        Ok(match self {
            Self::Bare(name) => format!("{box_owner}/{name}"),
            Self::Owned { owner, name } => format!("{owner}/{name}"),
        }
        .parse()?)
    }
}

impl fmt::Display for GrantTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bare(name) => write!(f, "{name}"),
            Self::Owned { owner, name } => write!(f, "{owner}/{name}"),
        }
    }
}

/// One `[[github.grants]]` entry: what the default branch lets a Box of the repository ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub target: GrantTarget,
    /// As written, without what they imply.
    pub permissions: GrantPermissions,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflows_bring_contents_write_and_a_grant_covers_what_it_implies() {
        let workflows = GrantPermissions::parse(["workflows:write"]).unwrap();
        let contents = GrantPermissions::parse(["contents:write"]).unwrap();
        let reads = GrantPermissions::parse(["contents:read"]).unwrap();

        assert_eq!(workflows.with_implied().to_string(), "contents:write workflows:write");
        assert!(workflows.with_implied().covers(&contents.with_implied()));
        assert!(contents.covers(&reads));
        assert!(!reads.covers(&contents));
        assert!(!contents.covers(&workflows.with_implied()));
        assert_eq!(workflows.highest(), Some(Level::Write));
    }

    #[test]
    fn a_permission_outside_the_table_is_refused_by_name() {
        let refused = |word: &str| GrantPermissions::parse([word]).unwrap_err().to_string();

        assert_eq!(
            refused("administration:write"),
            "'administration:write' names no permission a grant may give, which are contents, pull_requests, \
             issues, workflows, actions, checks, statuses"
        );
        assert_eq!(
            refused("workflows:read"),
            "'workflows:read' is not a level of workflows, which may be write"
        );
        assert_eq!(
            refused("workflows"),
            "'workflows' is not name:level, such as workflows:write"
        );
        assert_eq!(
            GrantPermissions::parse(["issues:read", "issues:write"])
                .unwrap_err()
                .to_string(),
            "issues is named twice"
        );
    }
}
