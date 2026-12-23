//! What GitHub says of the tools, skill packs and skill sets a Launch installs (#548): their
//! releases with notes, a branch's head, and the commits between two of its commits. Asked in the
//! background for all Boxes at once (`refresh`, every 30 minutes), with `If-None-Match` so an
//! unchanged answer costs no rate limit, and kept in the `database` cache store. A page, `sc`
//! and MCP read only the cache: GitHub failing or rate limiting leaves the last answer and a
//! sentence, never an error.
//!
//! The repositories are public ones on github.com, not the Kitchen's GitHub, and are asked
//! without a token (`KITCHEN_UPSTREAM_API_URL`, empty turns it off). Release notes are text from
//! other people: they are shown as text and never followed.

use std::collections::{BTreeMap, BTreeSet};

use laravel::cache;
use laravel::config::Section;
use laravel::http::client::{self, Response};
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use super::sources::{self, Upstream};
use super::state::Observed;
use crate::actions::t3_version::Version;

/// Where the upstream repositories are asked.
#[derive(Debug, Clone, Section)]
pub struct UpstreamConfig {
    /// GitHub's API for the public repositories of the tools and packs. Empty: nothing is asked.
    #[env("KITCHEN_UPSTREAM_API_URL", default = "https://api.github.com")]
    pub api_url: String,
}

/// Releases kept per repository, newest first.
const RELEASES_KEPT: usize = 40;
/// Pages of 100 releases read per repository at most: T3 publishes many nightlies between two releases.
const PAGES: usize = 3;
const NOTES_CHARS: usize = 6_000;
const COMMITS_KEPT: usize = 100;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Releases {
    pub etag: Option<String>,
    pub checked_at: Option<Timestamp>,
    /// Why the last ask did not give an answer. The releases are the last ones GitHub gave.
    pub error: Option<String>,
    pub items: Vec<Release>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub name: Option<String>,
    pub url: String,
    pub published_at: Option<String>,
    /// The release's notes as GitHub has them, cut to [`NOTES_CHARS`]. Untrusted text.
    pub notes: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Branch {
    pub etag: Option<String>,
    pub checked_at: Option<Timestamp>,
    pub error: Option<String>,
    pub head: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Commits {
    /// How many commits GitHub counts between the two; `items` holds at most [`COMMITS_KEPT`].
    pub total: usize,
    pub items: Vec<Commit>,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Commit {
    pub sha: String,
    pub title: String,
    pub url: String,
    pub author: Option<String>,
    pub date: Option<String>,
}

fn releases_key(repo: &str) -> String {
    format!("upstream:releases:{repo}")
}

/// The same releases without their notes, for the summary every Box card asks for.
fn brief_key(repo: &str) -> String {
    format!("upstream:releases-brief:{repo}")
}

/// Keeps a repository's releases, and a copy without their notes for [`Known::read`]'s summary.
async fn put_releases(store: &cache::Repository, repo: &str, releases: &Releases) -> laravel::Result<()> {
    let ttl = 30.days();
    store.put(&releases_key(repo), releases, ttl).await?;
    let mut brief = releases.clone();
    for release in &mut brief.items {
        release.notes.clear();
    }
    store.put(&brief_key(repo), &brief, ttl).await
}

fn branch_key(repo: &str, branch: &str) -> String {
    format!("upstream:branch:{repo}:{branch}")
}

fn compare_key(repo: &str, from: &str, to: &str) -> String {
    format!("upstream:compare:{repo}:{from}...{to}")
}

/// What is cached of every upstream, for one preview or for all of them.
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub releases: BTreeMap<String, Releases>,
    pub branches: BTreeMap<(String, String), Branch>,
    pub commits: BTreeMap<(String, String, String), Commits>,
}

impl Known {
    /// The cached answers for every upstream, and the commit ranges these states need. Without
    /// `notes`, the releases come without their notes, which only a changelog shows.
    pub async fn read(states: &[&Observed], notes: bool) -> laravel::Result<Self> {
        let store = cache::store("database")?;
        let mut known = Self::default();
        for upstream in sources::upstreams() {
            match upstream {
                Upstream::Releases(repo) => {
                    let key = if notes { releases_key(repo) } else { brief_key(repo) };
                    if let Some(releases) = store.get::<Releases>(&key).await.unwrap_or(None) {
                        known.releases.insert(repo.to_owned(), releases);
                    }
                }
                Upstream::Branch(repo, branch) => {
                    let Some(found) = store.get::<Branch>(&branch_key(repo, branch)).await.unwrap_or(None) else {
                        continue;
                    };
                    if let Some(head) = &found.head {
                        for from in sources::commits_on_boxes(states, repo) {
                            if let Some(commits) = store
                                .get::<Commits>(&compare_key(repo, &from, head))
                                .await
                                .unwrap_or(None)
                            {
                                known.commits.insert((repo.to_owned(), from, head.clone()), commits);
                            }
                        }
                    }
                    known.branches.insert((repo.to_owned(), branch.to_owned()), found);
                }
            }
        }
        Ok(known)
    }

    /// The newest release of a repository, when GitHub ever said.
    pub fn latest(&self, repo: &str) -> Option<&Release> {
        self.releases.get(repo)?.items.first()
    }

    /// The releases after `from` up to and including `to`, newest first. Without `from`, `to` alone.
    pub fn between(&self, repo: &str, from: Option<Version>, to: Version) -> Vec<Release> {
        let Some(releases) = self.releases.get(repo) else {
            return Vec::new();
        };
        releases
            .items
            .iter()
            .filter(|release| {
                release.version <= to && from.map_or(release.version == to, |from| release.version > from)
            })
            .cloned()
            .collect()
    }

    pub fn head(&self, repo: &str, branch: &str) -> Option<&str> {
        self.branches
            .get(&(repo.to_owned(), branch.to_owned()))?
            .head
            .as_deref()
    }

    pub fn commits(&self, repo: &str, from: &str, to: &str) -> Option<&Commits> {
        self.commits.get(&(repo.to_owned(), from.to_owned(), to.to_owned()))
    }

    /// When GitHub was last asked, and why the last asks failed, for the preview to say.
    pub fn health(&self) -> Health {
        let mut checked = Vec::new();
        let mut errors = BTreeSet::new();
        for releases in self.releases.values() {
            checked.extend(releases.checked_at);
            errors.extend(releases.error.clone());
        }
        for branch in self.branches.values() {
            checked.extend(branch.checked_at);
            errors.extend(branch.error.clone());
        }
        Health {
            checked_at: checked.into_iter().min(),
            never_asked: self.releases.is_empty() && self.branches.is_empty(),
            error: errors.into_iter().next(),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Health {
    /// The oldest of the last asks.
    pub checked_at: Option<Timestamp>,
    pub never_asked: bool,
    pub error: Option<String>,
}

/// Version of a tag: what follows its prefix (`v`, `rust-v`), when that is `major.minor.patch`.
/// A pre-release or nightly is none.
pub fn tag_version(tag: &str) -> Option<Version> {
    let start = tag.find(|c: char| c.is_ascii_digit())?;
    tag[start..].parse().ok()
}

/// Asks GitHub about every upstream and every commit range the Boxes need. Each failure is kept
/// with the last answer; a rate limit ends the round.
pub async fn refresh() -> laravel::Result<()> {
    let api = laravel::config()
        .section::<UpstreamConfig>()
        .api_url
        .trim_end_matches('/')
        .to_owned();
    if api.is_empty() {
        return Ok(());
    }
    let store = cache::store("database")?;
    let ttl = 30.days();
    let states = super::all_states().await?;
    let states: Vec<&Observed> = states.iter().collect();
    let upstreams = sources::upstreams();
    for (at, upstream) in upstreams.iter().enumerate() {
        let outcome = match *upstream {
            Upstream::Releases(repo) => {
                let old = store
                    .get::<Releases>(&releases_key(repo))
                    .await
                    .unwrap_or(None)
                    .unwrap_or_default();
                let (new, outcome) = releases(&api, repo, old).await;
                put_releases(&store, repo, &new).await?;
                outcome
            }
            Upstream::Branch(repo, branch) => {
                let key = branch_key(repo, branch);
                let old = store.get::<Branch>(&key).await.unwrap_or(None).unwrap_or_default();
                let (new, outcome) = head(&api, repo, branch, old).await;
                store.put(&key, &new, ttl).await?;
                if let Some(head) = &new.head {
                    for from in sources::commits_on_boxes(&states, repo) {
                        let key = compare_key(repo, &from, head);
                        if from == *head || store.get::<Commits>(&key).await.unwrap_or(None).is_some() {
                            continue;
                        }
                        match compare(&api, repo, &from, head).await {
                            Ok(commits) => store.put(&key, &commits, ttl).await?,
                            Err(Asked::RateLimited) => return skipped(&upstreams[at + 1..]).await,
                            Err(Asked::Failed(why)) => tracing::warn!(repo, from, why, "commits not read"),
                        }
                    }
                }
                outcome
            }
        };
        if outcome == Outcome::RateLimited {
            tracing::warn!("GitHub's rate limit for the upstream repositories is used up; the rest waits");
            return skipped(&upstreams[at + 1..]).await;
        }
    }
    Ok(())
}

/// The upstreams a rate limit left unasked keep their last answer and say why it is not newer.
async fn skipped(upstreams: &[Upstream]) -> laravel::Result<()> {
    let store = cache::store("database")?;
    let ttl = 30.days();
    for upstream in upstreams {
        match *upstream {
            Upstream::Releases(repo) => {
                let mut old = store
                    .get::<Releases>(&releases_key(repo))
                    .await
                    .unwrap_or(None)
                    .unwrap_or_default();
                old.error = Some(RATE_LIMITED.into());
                put_releases(&store, repo, &old).await?;
            }
            Upstream::Branch(repo, branch) => {
                let key = branch_key(repo, branch);
                let mut old = store.get::<Branch>(&key).await.unwrap_or(None).unwrap_or_default();
                old.error = Some(RATE_LIMITED.into());
                store.put(&key, &old, ttl).await?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Answered,
    Failed,
    RateLimited,
}

enum Asked {
    RateLimited,
    Failed(String),
}

async fn get(url: &str, etag: Option<&str>) -> Result<Response, Asked> {
    let mut request = client::get(url)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .timeout(15.seconds());
    if let Some(etag) = etag {
        request = request.header("if-none-match", etag);
    }
    let response = request.await.map_err(|error| {
        tracing::warn!(url, %error, "GitHub did not answer");
        Asked::Failed("GitHub did not answer".into())
    })?;
    if crate::actions::github::RateLimited::of(&response).is_some() {
        return Err(Asked::RateLimited);
    }
    let status = response.status().as_u16();
    if status != 304 && !response.status().is_success() {
        return Err(Asked::Failed(format!("GitHub answered HTTP {status}")));
    }
    Ok(response)
}

const RATE_LIMITED: &str = "GitHub's rate limit was used up";

async fn releases(api: &str, repo: &str, mut old: Releases) -> (Releases, Outcome) {
    old.checked_at = Some(Timestamp::from(laravel::now()));
    let mut items = Vec::new();
    let mut etag = None;
    for page in 1..=PAGES {
        let url = format!("{api}/repos/{repo}/releases?per_page=100&page={page}");
        let response = match get(&url, (page == 1).then_some(old.etag.as_deref()).flatten()).await {
            Ok(response) => response,
            Err(Asked::RateLimited) => {
                old.error = Some(RATE_LIMITED.to_owned());
                return (old, Outcome::RateLimited);
            }
            Err(Asked::Failed(why)) => {
                old.error = Some(why);
                return (old, Outcome::Failed);
            }
        };
        if response.status().as_u16() == 304 {
            old.error = None;
            return (old, Outcome::Answered);
        }
        if page == 1 {
            etag = response.header("etag").map(str::to_owned);
        }
        let Ok(listed) = response.json::<Vec<GitHubRelease>>() else {
            old.error = Some("GitHub's answer about the releases could not be read".to_owned());
            return (old, Outcome::Failed);
        };
        let last_page = listed.len() < 100;
        items.extend(listed.into_iter().filter_map(GitHubRelease::stable));
        if last_page || items.len() >= RELEASES_KEPT {
            break;
        }
    }
    items.sort_by_key(|item| std::cmp::Reverse(item.version));
    items.dedup_by(|a, b| a.version == b.version);
    items.truncate(RELEASES_KEPT);
    (
        Releases {
            etag,
            checked_at: old.checked_at,
            error: None,
            items,
        },
        Outcome::Answered,
    )
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    name: Option<String>,
    html_url: String,
    published_at: Option<String>,
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

impl GitHubRelease {
    fn stable(self) -> Option<Release> {
        if self.draft || self.prerelease {
            return None;
        }
        Some(Release {
            version: tag_version(&self.tag_name)?,
            url: github_link(&self.html_url)?,
            tag: self.tag_name,
            name: self.name.filter(|name| !name.trim().is_empty()),
            published_at: self.published_at,
            notes: cut(self.body.unwrap_or_default().trim(), NOTES_CHARS),
        })
    }
}

/// A link GitHub gave, only when it leads to github.com: release notes are not followed anywhere else.
fn github_link(url: &str) -> Option<String> {
    url.starts_with("https://github.com/").then(|| url.to_owned())
}

fn cut(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

async fn head(api: &str, repo: &str, branch: &str, mut old: Branch) -> (Branch, Outcome) {
    old.checked_at = Some(Timestamp::from(laravel::now()));
    let url = format!("{api}/repos/{repo}/commits/{branch}");
    let response = match get(&url, old.etag.as_deref()).await {
        Ok(response) => response,
        Err(Asked::RateLimited) => {
            old.error = Some(RATE_LIMITED.to_owned());
            return (old, Outcome::RateLimited);
        }
        Err(Asked::Failed(why)) => {
            old.error = Some(why);
            return (old, Outcome::Failed);
        }
    };
    if response.status().as_u16() != 304 {
        #[derive(Deserialize)]
        struct Head {
            sha: String,
        }
        match response.json::<Head>() {
            Ok(Head { sha }) if is_commit(&sha) => {
                old.head = Some(sha);
                old.etag = response.header("etag").map(str::to_owned);
            }
            _ => {
                old.error = Some("GitHub's answer about the branch could not be read".to_owned());
                return (old, Outcome::Failed);
            }
        }
    }
    old.error = None;
    (old, Outcome::Answered)
}

pub fn is_commit(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit())
}

async fn compare(api: &str, repo: &str, from: &str, to: &str) -> Result<Commits, Asked> {
    let response = get(&format!("{api}/repos/{repo}/compare/{from}...{to}?per_page=100"), None).await?;
    #[derive(Deserialize)]
    struct Compared {
        total_commits: usize,
        html_url: String,
        commits: Vec<Listed>,
    }
    #[derive(Deserialize)]
    struct Listed {
        sha: String,
        html_url: String,
        commit: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        message: String,
        author: Option<Author>,
    }
    #[derive(Deserialize)]
    struct Author {
        name: Option<String>,
        date: Option<String>,
    }
    let compared: Compared = response
        .json()
        .map_err(|_| Asked::Failed("GitHub's comparison could not be read".to_owned()))?;
    let mut items: Vec<Commit> = compared
        .commits
        .into_iter()
        .filter(|listed| is_commit(&listed.sha))
        .filter_map(|listed| {
            Some(Commit {
                url: github_link(&listed.html_url)?,
                title: cut(listed.commit.message.lines().next().unwrap_or_default(), 200),
                author: listed.commit.author.as_ref().and_then(|author| author.name.clone()),
                date: listed.commit.author.and_then(|author| author.date),
                sha: listed.sha,
            })
        })
        .collect();
    items.reverse();
    items.truncate(COMMITS_KEPT);
    Ok(Commits {
        total: compared.total_commits,
        items,
        url: github_link(&compared.html_url)
            .unwrap_or_else(|| format!("https://github.com/{repo}/compare/{from}...{to}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_is_a_version_after_its_prefix_and_a_pre_release_is_none() {
        assert_eq!(tag_version("v1.0.1"), "1.0.1".parse().ok());
        assert_eq!(tag_version("rust-v0.180.0"), "0.180.0".parse().ok());
        assert_eq!(tag_version("1.6.3"), "1.6.3".parse().ok());
        assert_eq!(tag_version("rust-v0.181.0-alpha.7"), None);
        assert_eq!(tag_version("v0.1.18-nightly.20261223.6670"), None);
        assert_eq!(tag_version("latest"), None);
    }

    #[test]
    fn releases_between_two_versions_leave_out_the_old_one_and_keep_the_new_one() {
        let release = |v: &str| Release {
            tag: format!("v{v}"),
            version: v.parse().unwrap(),
            name: None,
            url: format!("https://github.com/o/r/releases/tag/v{v}"),
            published_at: None,
            notes: String::new(),
        };
        let mut known = Known::default();
        known.releases.insert(
            "o/r".into(),
            Releases {
                items: vec![release("1.0.2"), release("1.0.1"), release("1.0.0"), release("0.9.0")],
                ..Releases::default()
            },
        );
        let tags = |from: Option<&str>, to: &str| {
            known
                .between("o/r", from.map(|v| v.parse().unwrap()), to.parse().unwrap())
                .into_iter()
                .map(|r| r.tag)
                .collect::<Vec<_>>()
        };
        assert_eq!(tags(Some("0.9.0"), "1.0.1"), ["v1.0.1", "v1.0.0"]);
        assert_eq!(tags(None, "1.0.1"), ["v1.0.1"]);
        assert_eq!(tags(Some("1.0.2"), "1.0.2"), Vec::<String>::new());
    }

    #[test]
    fn only_links_to_github_are_kept() {
        assert!(github_link("https://github.com/o/r/releases/tag/v1").is_some());
        assert!(github_link("javascript:alert(1)").is_none());
        assert!(github_link("https://github.com.evil.example/").is_none());
    }
}
