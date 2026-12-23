use std::fmt;

use serde::{Deserialize, Serialize};

use crate::actions::github::Repository;

/// What a Box is for: a repository, an issue of it, or a pull request of it. Parsed once, from a
/// URL or from a Box's record, and then trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchTarget {
    pub repository: Repository,
    pub kind: TargetKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetKind {
    Repository,
    Issue(u64),
    PullRequest(u64),
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InvalidTarget {
    #[error("{0:?} is not a kind of Launch Target; the kinds are repo, issues and pull")]
    Kind(String),
    #[error("an issue or a pull request needs a number above 0")]
    Number,
    #[error("a repository target has no number")]
    NumberOnRepository,
}

impl LaunchTarget {
    pub fn issue(repository: Repository, number: u64) -> Self {
        Self {
            repository,
            kind: TargetKind::Issue(number),
        }
    }

    /// From the words a URL and a Box's record use: `repo`, `issues` or `pull`, and the number.
    pub fn from_words(repository: Repository, kind: &str, number: Option<u64>) -> Result<Self, InvalidTarget> {
        let kind = match (kind, number) {
            ("repo", None) => TargetKind::Repository,
            ("repo", Some(_)) => return Err(InvalidTarget::NumberOnRepository),
            ("issues", Some(number)) if number > 0 => TargetKind::Issue(number),
            ("pull", Some(number)) if number > 0 => TargetKind::PullRequest(number),
            ("issues" | "pull", _) => return Err(InvalidTarget::Number),
            (other, _) => return Err(InvalidTarget::Kind(other.to_owned())),
        };

        Ok(Self { repository, kind })
    }

    /// The word `box.sh` and the Kitchen's URLs use for the kind.
    pub fn kind_word(&self) -> &'static str {
        match self.kind {
            TargetKind::Repository => "repo",
            TargetKind::Issue(_) => "issues",
            TargetKind::PullRequest(_) => "pull",
        }
    }

    pub fn number(&self) -> Option<u64> {
        match self.kind {
            TargetKind::Repository => None,
            TargetKind::Issue(number) | TargetKind::PullRequest(number) => Some(number),
        }
    }

    /// What a person calls the target: the repository, an issue or a pull request.
    pub fn noun(&self) -> &'static str {
        match self.kind {
            TargetKind::Repository => "repository",
            TargetKind::Issue(_) => "issue",
            TargetKind::PullRequest(_) => "pull request",
        }
    }

    /// The target's launch page in the Kitchen, which is also its path on GitHub.
    /// The branch Box number `instance` (#547) of an issue or a pull request works on, so that
    /// Boxes of one target never push to one branch: `issues/<n>-i<k>`, or for a pull request a
    /// branch `pr<n>-i<k>` started from its head. A repository's Boxes stay on its default branch.
    pub fn instance_branch(&self, instance: u32) -> Option<String> {
        match self.kind {
            TargetKind::Repository => None,
            TargetKind::Issue(number) => Some(format!("issues/{number}-i{instance}")),
            TargetKind::PullRequest(number) => Some(format!("pr{number}-i{instance}")),
        }
    }

    pub fn path(&self) -> String {
        match self.number() {
            Some(number) => format!("/{}/{}/{number}", self.repository, self.kind_word()),
            None => format!("/{}", self.repository),
        }
    }
}

/// `owner/name#12`, `owner/name PR #12` or `owner/name`.
impl fmt::Display for LaunchTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            TargetKind::Repository => write!(f, "{}", self.repository),
            TargetKind::Issue(number) => write!(f, "{}#{number}", self.repository),
            TargetKind::PullRequest(number) => write!(f, "{} PR #{number}", self.repository),
        }
    }
}

/// A Box's name, which is its Machine's name: one DNS label.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BoxName(String);

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum InvalidBoxName {
    #[error("the Box name {0:?} does not start with a letter, and Sandcastle refuses such a Machine name")]
    Start(String),
    #[error("the Box name {name:?} has {length} characters, and a Machine name holds at most 63")]
    Length { name: String, length: usize },
    #[error("{0:?} is not a Box name: lower case letters, digits and dashes, not ending in a dash")]
    Characters(String),
}

impl BoxName {
    /// kitchen-setup's rule: `<login>-<repo>` with `-<n>` for an issue and `-pr<n>` for a pull
    /// request, in lower case, every other character a dash. A repository of any owner but
    /// `default_owner` (`KITCHEN_GITHUB_ORG`, any case) is `<login>-<owner>-<repo>…`, so two
    /// owners' repositories of one name are two Boxes; the default owner's names stay as they
    /// were before other owners. Without a default owner every owner is another.
    pub fn of(login: &str, target: &LaunchTarget, default_owner: Option<&str>) -> Result<Self, InvalidBoxName> {
        let suffix = match target.kind {
            TargetKind::Repository => String::new(),
            TargetKind::Issue(number) => format!("-{number}"),
            TargetKind::PullRequest(number) => format!("-pr{number}"),
        };
        let owner = target.repository.owner();
        let repository = match default_owner {
            Some(default) if owner.eq_ignore_ascii_case(default) => target.repository.name().to_owned(),
            _ => format!("{owner}-{}", target.repository.name()),
        };
        let name: String = format!("{login}-{repository}{suffix}")
            .chars()
            .map(|c| match c.to_ascii_lowercase() {
                c @ ('a'..='z' | '0'..='9' | '-') => c,
                _ => '-',
            })
            .collect();

        name.try_into()
    }

    /// The name of the person's Box number `instance` for the same target (#547): this first
    /// Box's name with `-i<instance>`, for 2 and up. `-<n>` alone is issue n's Box, so the `i`
    /// keeps a repository's second Box from taking issue 2's name.
    pub fn instance(&self, instance: u32) -> Result<Self, InvalidBoxName> {
        format!("{}-i{instance}", self.0).try_into()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for BoxName {
    type Error = InvalidBoxName;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        let label = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        if name.is_empty() || !name.chars().all(label) || name.ends_with('-') {
            return Err(InvalidBoxName::Characters(name));
        }
        if !name.starts_with(|c: char| c.is_ascii_lowercase()) {
            return Err(InvalidBoxName::Start(name));
        }
        if name.len() > 63 {
            let length = name.len();
            return Err(InvalidBoxName::Length { name, length });
        }

        Ok(Self(name))
    }
}

impl std::str::FromStr for BoxName {
    type Err = InvalidBoxName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        name.to_owned().try_into()
    }
}

impl From<BoxName> for String {
    fn from(name: BoxName) -> Self {
        name.0
    }
}

impl fmt::Display for BoxName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
