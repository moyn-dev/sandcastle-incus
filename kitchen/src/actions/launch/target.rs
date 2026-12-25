use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::actions::github::Repository;
use crate::actions::links::source::{self, Link, PostId};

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

    /// The branch of its own that another Box (#547), `name`, of an issue or a pull request works
    /// on: `box/<name>`. The name holds the login, so no two Boxes share it, and it does not start
    /// with `issues/<n>-` or a pull request's head, so the first Box never takes its pull requests
    /// for follow-ups. A repository's Boxes stay on its default branch.
    pub fn another_branch(&self, name: &BoxName) -> Option<String> {
        match self.kind {
            TargetKind::Repository => None,
            TargetKind::Issue(_) | TargetKind::PullRequest(_) => Some(format!("box/{name}")),
        }
    }

    /// The target's launch page in the Kitchen, which is also its path on GitHub.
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

/// What any Box is for (#613, ADR-0008 decision 1): a repository, an issue or a pull request, or
/// a link. Code that needs a repository takes [`LaunchTarget`], so the compiler finds every
/// place that must branch; a link never reaches GitHub, repository secrets or a repository image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Repository(LaunchTarget),
    Link(LinkTarget),
}

/// A link a Box is for: what it is read from, and its one canonical URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTarget {
    source: LinkSource,
    url: CanonicalUrl,
}

/// Where a link's text comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSource {
    X(PostId),
    Web,
}

/// A link with no user part, query or fragment: one source, one URL. Only [`LinkTarget`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalUrl(String);

impl CanonicalUrl {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CanonicalUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl LinkTarget {
    pub fn x(id: PostId) -> Self {
        Self {
            source: LinkSource::X(id),
            url: CanonicalUrl(id.url()),
        }
    }

    /// The link a Box's record keeps, which is canonical or an error.
    pub fn stored(url: &str) -> Option<Self> {
        let target = match source::link(url).ok()? {
            Link::X(id) => Self::x(id),
            Link::Web(url) => Self {
                source: LinkSource::Web,
                url: CanonicalUrl(url.into()),
            },
        };

        (target.url.as_str() == url).then_some(target)
    }

    pub fn source(&self) -> LinkSource {
        self.source
    }

    pub fn url(&self) -> &CanonicalUrl {
        &self.url
    }
}

impl Target {
    /// The repository target, `None` for a link.
    pub fn launch_target(&self) -> Option<&LaunchTarget> {
        match self {
            Self::Repository(target) => Some(target),
            Self::Link(_) => None,
        }
    }

    /// The repository the Box is for, `None` for a link: such a Box is its launcher's alone, and
    /// nothing asks GitHub about it.
    pub fn repository(&self) -> Option<&Repository> {
        self.launch_target().map(|target| &target.repository)
    }

    /// The word `boxes.kind` holds.
    pub fn kind_word(&self) -> &'static str {
        match self {
            Self::Repository(target) => target.kind_word(),
            Self::Link(_) => LINK_KIND,
        }
    }

    pub fn number(&self) -> Option<u64> {
        self.launch_target().and_then(LaunchTarget::number)
    }

    /// What a stored row (a Box's record, an archive) says it was for. A row of kind `link` with an
    /// owner, a repository or a number, or without a canonical link, is an error, and so is another
    /// kind with a link.
    pub fn stored(
        owner: &str,
        repo: &str,
        kind: &str,
        number: Option<u64>,
        link_url: Option<&str>,
    ) -> laravel::Result<Self> {
        let inconsistent = || laravel::Error::msg("a stored row does not say what its Box is for");
        match (kind == LINK_KIND, link_url) {
            (true, Some(url)) if owner.is_empty() && repo.is_empty() && number.is_none() => {
                LinkTarget::stored(url).map(Self::Link).ok_or_else(inconsistent)
            }
            (false, None) => {
                let repository: Repository = format!("{owner}/{repo}").parse()?;
                Ok(Self::Repository(LaunchTarget::from_words(repository, kind, number)?))
            }
            _ => Err(inconsistent()),
        }
    }
}

/// The repository a row names, `None` when it names none: a row of a Box for a link.
pub fn stored_repository(owner: &str, repo: &str) -> laravel::Result<Option<Repository>> {
    if owner.is_empty() && repo.is_empty() {
        return Ok(None);
    }

    Ok(Some(format!("{owner}/{repo}").parse()?))
}

/// The word of a Box for a link in `boxes.kind`.
pub const LINK_KIND: &str = "link";

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repository(target) => target.fmt(f),
            Self::Link(link) => link.url.fmt(f),
        }
    }
}

impl From<LaunchTarget> for Target {
    fn from(target: LaunchTarget) -> Self {
        Self::Repository(target)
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

    /// The name of `login`'s Box for a link: `<login>-x-<post id in base 36>` for an X post,
    /// `<login>-web-<10 characters of base32(SHA-256(URL))>` for an article. It is not the key:
    /// a person's Box for a link is found by its URL.
    pub fn of_link(login: &str, target: &LinkTarget) -> Result<Self, InvalidBoxName> {
        let login: String = login
            .chars()
            .map(|c| match c.to_ascii_lowercase() {
                c @ ('a'..='z' | '0'..='9' | '-') => c,
                _ => '-',
            })
            .collect();

        match target.source() {
            LinkSource::X(id) => format!("{login}-x-{}", base36(id.number())).try_into(),
            LinkSource::Web => format!("{login}-web-{}", short_hash(target.url().as_str())).try_into(),
        }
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

/// The first 10 characters of the lower-case base32 (RFC 4648) of `text`'s SHA-256.
fn short_hash(text: &str) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let digest = Sha256::digest(text);
    let bits = digest
        .iter()
        .take(8)
        .fold(0u64, |bits, byte| bits << 8 | u64::from(*byte));

    (0..10)
        .map(|n| char::from(ALPHABET[(bits >> (59 - 5 * n) & 31) as usize]))
        .collect()
}

fn base36(mut number: u64) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit((number % 36) as u32, 36).expect("below 36"));
        number /= 36;
        if number == 0 {
            break;
        }
    }

    digits.iter().rev().collect()
}
