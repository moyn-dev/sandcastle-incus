//! What the publishers say of the tools, skill packs and skill sets a Launch installs (#548, #574):
//! GitHub's releases with notes, a branch's head and the commits between two of its commits, and
//! the versions npm, nodejs.org and 1Password list for the tools that have no GitHub releases.
//! Asked in the background for all Boxes at once (`refresh`, every 30 minutes), with
//! `If-None-Match`, and kept in the `database` cache store. A page, `sc`, MCP and a Launch's
//! `latest.tsv` (`latest`) read only the cache: an upstream failing or rate limiting leaves the
//! last answer and a sentence, never an error.
//!
//! The repositories are public ones on github.com (`KITCHEN_UPSTREAM_API_URL`, empty turns the
//! whole refresh off). When that is the GitHub of the Kitchen's own App, the refresh asks with an
//! installation token of the App, since GitHub waives the cost of a `304` only for an authorized
//! request; otherwise, or without an App, it asks without one. Release notes are text from other
//! people: they are shown as text and never followed.

use std::collections::{BTreeMap, BTreeSet};

use laravel::cache;
use laravel::config::Section;
use laravel::http::client::{self, Response};
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use super::sources::{self, Lookup, Tool, Upstream};
use super::state::Observed;
use crate::actions::t3_version::Version;

/// Where the upstream repositories are asked.
#[derive(Debug, Clone, Section)]
pub struct UpstreamConfig {
    /// GitHub's API for the public repositories of the tools and packs. Empty: nothing is asked.
    #[env("KITCHEN_UPSTREAM_API_URL", default = "https://api.github.com")]
    pub api_url: String,
    /// The npm registry, for `npm:` tools' `dist-tags.latest`.
    #[env("KITCHEN_UPSTREAM_NPM_URL", default = "https://registry.npmjs.org")]
    pub npm_url: String,
    /// Where Node's `index.json` is.
    #[env("KITCHEN_UPSTREAM_NODE_URL", default = "https://nodejs.org/dist")]
    pub node_url: String,
    /// 1Password's update check for its CLI, whose answer's `version` is the newest release.
    #[env(
        "KITCHEN_UPSTREAM_1PASSWORD_URL",
        default = "https://app-updates.agilebits.com/check/1/0/CLI2/en/2.0.0/N"
    )]
    pub one_password_url: String,
}

/// Releases kept per repository, newest first.
const RELEASES_KEPT: usize = 40;
/// Releases asked for per page. GitHub gives up on a page of 100 of Codex's, which have about 194
/// assets each (#580): 100 answered `504` after 11 seconds, 20 in about 3.
const PER_PAGE: usize = 20;
/// Pages read per repository at most, the 300 releases of before #580: T3 and Codex publish many
/// nightlies and alphas between two releases.
///
/// Requests per repository and refresh: `releases/latest` and the list's first page when both
/// are unchanged (two `304`, which cost an authorized ask nothing), else `releases/latest` and
/// one to [`PAGES`] pages, until [`RELEASES_KEPT`] stable ones are read or a page is not full.
/// `tests/box_changes.rs` counts them.
const PAGES: usize = 15;
const NOTES_CHARS: usize = 6_000;
const COMMITS_KEPT: usize = 100;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Releases {
    pub etag: Option<String>,
    /// When it was last asked, answered or not.
    pub checked_at: Option<Timestamp>,
    /// When it last answered, with a 2xx or a `304`. `None` in an entry kept before #576.
    #[serde(default)]
    pub answered_at: Option<Timestamp>,
    /// Why the last ask did not give an answer. The releases are the last ones GitHub gave.
    pub error: Option<String>,
    /// The list's and `latest`'s stable releases, newest first.
    pub items: Vec<Release>,
    /// The ETag of `releases/latest`, which is asked apart from the list (#580).
    #[serde(default)]
    pub latest_etag: Option<String>,
    /// The release the publisher marks as latest, when it is one mise installs. It is also in
    /// `items`, and kept here so that an unchanged answer still has it to add.
    #[serde(default)]
    pub latest: Option<Release>,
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

/// The stable versions a publisher that has no GitHub releases lists for a tool: npm's
/// `latest`, every Node release, 1Password's newest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Listed {
    pub etag: Option<String>,
    pub checked_at: Option<Timestamp>,
    #[serde(default)]
    pub answered_at: Option<Timestamp>,
    pub error: Option<String>,
    pub versions: Vec<Version>,
    /// When each listed version came out, as Node's `index.json` says, or when the refresh first
    /// found it listed (npm, 1Password), carried over each time the list is read again (#576).
    #[serde(default)]
    pub dates: BTreeMap<String, Dated>,
}

/// The date of a listed version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dated {
    pub date: String,
    pub kind: DateKind,
}

/// Whether a date is the publisher's release date or the time the Kitchen first found the version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DateKind {
    Released,
    Found,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Branch {
    pub etag: Option<String>,
    pub checked_at: Option<Timestamp>,
    #[serde(default)]
    pub answered_at: Option<Timestamp>,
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
    for release in brief.items.iter_mut().chain(&mut brief.latest) {
        release.notes.clear();
    }
    store.put(&brief_key(repo), &brief, ttl).await
}

fn listed_key(mise: &str) -> String {
    format!("upstream:versions:{mise}")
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
    /// By the tool's mise name.
    pub listed: BTreeMap<String, Listed>,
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
                Upstream::Versions(tool) => {
                    if let Some(listed) = store.get::<Listed>(&listed_key(&tool.mise)).await.unwrap_or(None) {
                        known.listed.insert(tool.mise.clone(), listed);
                    }
                }
            }
        }
        Ok(known)
    }

    /// What the cache holds of where each tool's newest release is looked up, without the commits.
    pub async fn of_tools() -> laravel::Result<Self> {
        Self::read(&[], false).await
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
        for (repo, releases) in &self.releases {
            checked.extend(releases.checked_at);
            // The source once, then its reason (`releases_reason`).
            // One failed ask names its own source; two name the lookup once, then their reasons.
            errors.extend(releases.error.as_deref().map(|error| match error.contains("; ") {
                false => error.to_owned(),
                true => format!("GitHub releases of {repo}: {}", releases_reason(repo, error)),
            }));
        }
        for branch in self.branches.values() {
            checked.extend(branch.checked_at);
            errors.extend(branch.error.clone());
        }
        for listed in self.listed.values() {
            checked.extend(listed.checked_at);
            errors.extend(listed.error.clone());
        }
        Health {
            checked_at: checked.into_iter().min(),
            never_asked: self.releases.is_empty() && self.branches.is_empty() && self.listed.is_empty(),
            error: errors.into_iter().next(),
        }
    }
}

/// The reason a repository's releases lookup failed, without its source: the refresh stores each
/// failed ask with its own source (`GitHub's latest release of <repo>: …`, `GitHub releases of
/// <repo>: …`) joined by `; `. Each reason once: `answered HTTP 504`, or `latest release: …;
/// release list: …` when they differ. A text without those prefixes is answered as it is.
pub fn releases_reason(repo: &str, error: &str) -> String {
    let asks = [
        (format!("GitHub's latest release of {repo}: "), "latest release"),
        (format!("GitHub releases of {repo}: "), "release list"),
    ];
    let parts: Vec<(Option<&str>, &str)> = error
        .split("; ")
        .map(|part| {
            asks.iter()
                .find_map(|(prefix, ask)| part.strip_prefix(prefix.as_str()).map(|why| (Some(*ask), why)))
                .unwrap_or((None, part))
        })
        .collect();
    let mut reasons: Vec<&str> = parts.iter().map(|(_, why)| *why).collect();
    reasons.dedup();
    if reasons.len() == 1 {
        return reasons[0].to_owned();
    }
    parts
        .iter()
        .map(|(ask, why)| match ask {
            Some(ask) => format!("{ask}: {why}"),
            None => (*why).to_owned(),
        })
        .collect::<Vec<_>>()
        .join("; ")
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

/// Asks every upstream, and GitHub about every commit range the Boxes need. Each failure is kept
/// with the last answer; GitHub's rate limit ends the round.
pub async fn refresh() -> laravel::Result<()> {
    let config = laravel::config().section::<UpstreamConfig>().clone();
    let api = config.api_url.trim_end_matches('/').to_owned();
    if api.is_empty() {
        return Ok(());
    }
    let github = GitHub {
        token: app_token(&api).await,
        api,
    };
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
                let (new, outcome) = releases(&github, repo, old).await;
                put_releases(&store, repo, &new).await?;
                outcome
            }
            Upstream::Versions(tool) => {
                let key = listed_key(&tool.mise);
                let old = store.get::<Listed>(&key).await.unwrap_or(None).unwrap_or_default();
                store.put(&key, &versions(&config, tool, old).await, ttl).await?;
                Outcome::Answered
            }
            Upstream::Branch(repo, branch) => {
                let key = branch_key(repo, branch);
                let old = store.get::<Branch>(&key).await.unwrap_or(None).unwrap_or_default();
                let (new, outcome) = head(&github, repo, branch, old).await;
                store.put(&key, &new, ttl).await?;
                if let Some(head) = &new.head {
                    for from in sources::commits_on_boxes(&states, repo) {
                        let key = compare_key(repo, &from, head);
                        if from == *head || store.get::<Commits>(&key).await.unwrap_or(None).is_some() {
                            continue;
                        }
                        match compare(&github, repo, &from, head).await {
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
            // Not GitHub's: its rate limit does not hold them up.
            Upstream::Versions(tool) => {
                let config = laravel::config().section::<UpstreamConfig>().clone();
                let key = listed_key(&tool.mise);
                let old = store.get::<Listed>(&key).await.unwrap_or(None).unwrap_or_default();
                store.put(&key, &versions(&config, tool, old).await, ttl).await?;
            }
        }
    }
    Ok(())
}

/// Where GitHub is asked, and with which token.
struct GitHub {
    api: String,
    token: Option<String>,
}

/// An installation token of the Kitchen's App, when the upstream is the App's own GitHub and the
/// App is installed on the Kitchen's organization. Minted once a round; any failure asks without.
async fn app_token(api: &str) -> Option<String> {
    if api != crate::actions::github::api_url() {
        return None;
    }
    let owner = crate::actions::owners::default_owner();
    if owner.is_empty() {
        return None;
    }
    match crate::actions::github_app::repository_reader(&owner).await {
        Ok(reader) => reader.map(|reader| reader.secret().to_owned()),
        Err(error) => {
            tracing::warn!(%error, "no App token for the upstream refresh; it asks without one");
            None
        }
    }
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

/// Asks GitHub; a failure is said with `source`, what was asked, so the preview names it (#580).
async fn send(github: &GitHub, url: &str, etag: Option<&str>, source: &str) -> Result<Response, Asked> {
    let mut request = client::get(url)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .timeout(15.seconds());
    if let Some(etag) = etag {
        request = request.header("if-none-match", etag);
    }
    if let Some(token) = &github.token {
        request = request.token(token);
    }
    let response = request.await.map_err(|error| {
        tracing::warn!(url, %error, "GitHub did not answer");
        Asked::Failed(format!("{source}: did not answer"))
    })?;
    if crate::actions::github::RateLimited::of(&response).is_some() {
        return Err(Asked::RateLimited);
    }
    Ok(response)
}

/// [`send`], and any answer but a success or `304` is a failure.
async fn get(github: &GitHub, url: &str, etag: Option<&str>, source: &str) -> Result<Response, Asked> {
    let response = send(github, url, etag, source).await?;
    let status = response.status().as_u16();
    if status != 304 && !response.status().is_success() {
        return Err(Asked::Failed(format!("{source}: answered HTTP {status}")));
    }
    Ok(response)
}

const RATE_LIMITED: &str = "GitHub's rate limit was used up";

/// A repository's releases: the newest from `releases/latest`, which answers fast however many
/// assets a release has, and the rest from the list, for the notes and for a tool whose rules
/// pass over the publisher's latest (#580). Each keeps what it knew when it fails.
async fn releases(github: &GitHub, repo: &str, old: Releases) -> (Releases, Outcome) {
    let checked_at = Some(Timestamp::from(laravel::now()));
    let answered_before = old.answered_at;
    let matching = sources::matching(repo);
    let mut errors = Vec::new();
    let mut outcome = Outcome::Answered;
    let (latest_etag, latest) = match marked_latest(github, repo, &old, matching).await {
        Ok(found) => found,
        Err(Asked::RateLimited) => {
            let error = Some(RATE_LIMITED.to_owned());
            return (
                Releases {
                    checked_at,
                    error,
                    ..old
                },
                Outcome::RateLimited,
            );
        }
        Err(Asked::Failed(why)) => {
            errors.push(why);
            outcome = Outcome::Failed;
            (old.latest_etag.clone(), old.latest.clone())
        }
    };
    let (etag, items) = match listed(github, repo, old.etag.as_deref(), matching, &old.items).await {
        Listing::Unchanged => (old.etag, old.items),
        Listing::Read {
            etag,
            items,
            reached_known,
        } if reached_known => {
            // The pages read are the truth down to their oldest release: a release pulled or turned
            // into a prerelease there is gone, and only the kept ones below it fill in the rest.
            let oldest = items.iter().map(|release| release.version).min();
            let below = old
                .items
                .into_iter()
                .filter(|kept| oldest.is_some_and(|oldest| kept.version < oldest));
            (etag, items.into_iter().chain(below).collect())
        }
        Listing::Read { etag, items, .. } => (etag, items),
        Listing::Stopped {
            read,
            why,
            rate_limited,
        } => {
            errors.push(why);
            outcome = if rate_limited {
                Outcome::RateLimited
            } else {
                Outcome::Failed
            };
            (old.etag, old.items.into_iter().chain(read).collect())
        }
    };
    (
        Releases {
            etag,
            checked_at,
            answered_at: if errors.is_empty() { checked_at } else { answered_before },
            error: (!errors.is_empty()).then(|| errors.join("; ")),
            items: newest_first(items, latest.as_ref()),
            latest_etag,
            latest,
        },
        outcome,
    )
}

/// `releases/latest` with its own ETag: the ETag and the release, when it is one mise installs.
/// A repository with no such release answers `404`, which is no failure.
async fn marked_latest(
    github: &GitHub,
    repo: &str,
    old: &Releases,
    matching: Option<&str>,
) -> Result<(Option<String>, Option<Release>), Asked> {
    let source = format!("GitHub's latest release of {repo}");
    let url = format!("{}/repos/{repo}/releases/latest", github.api);
    let response = send(github, &url, old.latest_etag.as_deref(), &source).await?;
    match response.status().as_u16() {
        304 => Ok((old.latest_etag.clone(), old.latest.clone())),
        404 => Ok((None, None)),
        _ if response.status().is_success() => match response.json::<GitHubRelease>() {
            Ok(release) => Ok((response.header("etag").map(str::to_owned), release.stable(matching))),
            Err(_) => Err(Asked::Failed(format!("{source}: its answer could not be read"))),
        },
        status => Err(Asked::Failed(format!("{source}: answered HTTP {status}"))),
    }
}

enum Listing {
    /// The first page's ETag still holds.
    Unchanged,
    Read {
        etag: Option<String>,
        items: Vec<Release>,
        /// The pages reached a release kept from before, so the older ones are those.
        reached_known: bool,
    },
    /// A page failed; `read` is what the pages before it gave.
    Stopped {
        read: Vec<Release>,
        why: String,
        rate_limited: bool,
    },
}

/// The list of releases in pages of [`PER_PAGE`], until [`RELEASES_KEPT`] stable ones are read or a
/// page reaches a release of `known`, the ones kept from before: Codex and T3 publish prereleases
/// between two refreshes, and without a token each page counts against GitHub's 60 an hour.
async fn listed(github: &GitHub, repo: &str, etag: Option<&str>, matching: Option<&str>, known: &[Release]) -> Listing {
    let source = format!("GitHub releases of {repo}");
    let mut items = Vec::new();
    let mut first_etag = None;
    for page in 1..=PAGES {
        let url = format!("{}/repos/{repo}/releases?per_page={PER_PAGE}&page={page}", github.api);
        let response = match get(github, &url, etag.filter(|_| page == 1), &source).await {
            Ok(response) => response,
            Err(Asked::RateLimited) => {
                let why = RATE_LIMITED.to_owned();
                return Listing::Stopped {
                    read: items,
                    why,
                    rate_limited: true,
                };
            }
            Err(Asked::Failed(why)) => {
                return Listing::Stopped {
                    read: items,
                    why,
                    rate_limited: false,
                };
            }
        };
        if response.status().as_u16() == 304 {
            return Listing::Unchanged;
        }
        if page == 1 {
            first_etag = response.header("etag").map(str::to_owned);
        }
        let Ok(page) = response.json::<Vec<GitHubRelease>>() else {
            let why = format!("{source}: its answer could not be read");
            return Listing::Stopped {
                read: items,
                why,
                rate_limited: false,
            };
        };
        let last_page = page.len() < PER_PAGE;
        let read: Vec<Release> = page
            .into_iter()
            .filter_map(|release| release.stable(matching))
            .collect();
        let reached_known = read
            .iter()
            .any(|release| known.iter().any(|kept| kept.version == release.version));
        items.extend(read);
        if reached_known {
            return Listing::Read {
                etag: first_etag,
                items,
                reached_known,
            };
        }
        if last_page || items.len() >= RELEASES_KEPT {
            break;
        }
    }
    Listing::Read {
        etag: first_etag,
        items,
        reached_known: false,
    }
}

/// The releases with `latest` among them once, newest first, at most [`RELEASES_KEPT`].
fn newest_first(mut items: Vec<Release>, latest: Option<&Release>) -> Vec<Release> {
    items.extend(latest.cloned());
    items.sort_by_key(|item| std::cmp::Reverse(item.version));
    items.dedup_by(|a, b| a.version == b.version);
    items.truncate(RELEASES_KEPT);
    items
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
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

impl GitHubRelease {
    /// The release as a version mise installs: no draft, no prerelease, a version after the tag's
    /// prefix, and with `matching` an asset whose name holds it.
    fn stable(self, matching: Option<&str>) -> Option<Release> {
        if self.draft || self.prerelease {
            return None;
        }
        if let Some(matching) = matching
            && !self.assets.iter().any(|asset| asset.name.contains(matching))
        {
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

async fn head(github: &GitHub, repo: &str, branch: &str, mut old: Branch) -> (Branch, Outcome) {
    old.checked_at = Some(Timestamp::from(laravel::now()));
    let url = format!("{}/repos/{repo}/commits/{branch}", github.api);
    let source = format!("GitHub's branch {branch} of {repo}");
    let response = match get(github, &url, old.etag.as_deref(), &source).await {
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
                old.error = Some(format!("{source}: its answer could not be read"));
                return (old, Outcome::Failed);
            }
        }
    }
    old.error = None;
    old.answered_at = old.checked_at;
    (old, Outcome::Answered)
}

pub fn is_commit(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit())
}

async fn compare(github: &GitHub, repo: &str, from: &str, to: &str) -> Result<Commits, Asked> {
    let url = format!("{}/repos/{repo}/compare/{from}...{to}?per_page=100", github.api);
    let source = format!("GitHub's comparison of {repo}");
    let response = get(github, &url, None, &source).await?;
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
        .map_err(|_| Asked::Failed(format!("{source}: its answer could not be read")))?;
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

/// How a publisher's answer is read into its stable versions.
type ReadVersions = fn(&[u8]) -> Option<Vec<Version>>;

/// Asks the publisher of a tool without GitHub releases which versions it has. A failure keeps
/// the last versions with the reason.
async fn versions(config: &UpstreamConfig, tool: &Tool, mut old: Listed) -> Listed {
    old.checked_at = Some(Timestamp::from(laravel::now()));
    let base = |url: &str| url.trim_end_matches('/').to_owned();
    let (url, read): (String, ReadVersions) = match &tool.lookup {
        Lookup::Npm(package) => (
            format!("{}/-/package/{package}/dist-tags", base(&config.npm_url)),
            npm_latest,
        ),
        Lookup::Node => (format!("{}/index.json", base(&config.node_url)), node_releases),
        Lookup::OnePassword => (config.one_password_url.clone(), one_password_newest),
        Lookup::GitHub(_) | Lookup::Nowhere => return old,
    };
    if url.is_empty() {
        old.error = Some("its lookup is turned off".into());
        return old;
    }
    let mut request = client::get(&url)
        .accept("application/json")
        .user_agent(&laravel::config().app.name)
        .timeout(15.seconds());
    if let Some(etag) = &old.etag {
        request = request.header("if-none-match", etag);
    }
    let response = match request.await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(url, %error, "a tool's publisher did not answer");
            old.error = Some(format!("{} did not answer", host(&url)));
            return old;
        }
    };
    let status = response.status().as_u16();
    if status == 304 {
        old.error = None;
        old.answered_at = old.checked_at;
        return old;
    }
    if !response.status().is_success() {
        old.error = Some(format!("{} answered HTTP {status}", host(&url)));
        return old;
    }
    match read(response.bytes()).filter(|versions| !versions.is_empty()) {
        Some(versions) => Listed {
            etag: response.header("etag").map(str::to_owned),
            checked_at: old.checked_at,
            answered_at: old.checked_at,
            error: None,
            dates: dated(
                &versions,
                &released_dates(&tool.lookup, response.bytes()),
                &old.dates,
                old.checked_at.unwrap_or_else(|| Timestamp::from(laravel::now())),
            ),
            versions,
        },
        None => {
            old.error = Some(format!("{}'s answer named no version", host(&url)));
            old
        }
    }
}

/// Each version's date (#576): the publisher's, else the time the refresh first found it listed,
/// kept from the earlier list while the version stays listed.
fn dated(
    versions: &[Version],
    released: &BTreeMap<String, String>,
    before: &BTreeMap<String, Dated>,
    now: Timestamp,
) -> BTreeMap<String, Dated> {
    versions
        .iter()
        .map(|version| {
            let key = String::from(*version);
            let date = match released.get(&key) {
                Some(date) => Dated {
                    date: date.clone(),
                    kind: DateKind::Released,
                },
                None => before
                    .get(&key)
                    .filter(|kept| kept.kind == DateKind::Found)
                    .cloned()
                    .unwrap_or_else(|| Dated {
                        date: now.to_string(),
                        kind: DateKind::Found,
                    }),
            };
            (key, date)
        })
        .collect()
}

/// The release dates a publisher's answer names, by version: only Node's `index.json` has them,
/// as `YYYY-MM-DD`; anything else is no date.
fn released_dates(lookup: &Lookup, body: &[u8]) -> BTreeMap<String, String> {
    #[derive(Deserialize)]
    struct Entry {
        version: String,
        date: Option<String>,
    }
    if *lookup != Lookup::Node {
        return BTreeMap::new();
    }
    let entries: Vec<Entry> = serde_json::from_slice(body).unwrap_or_default();
    entries
        .into_iter()
        .filter_map(|entry| {
            let date = entry.date.filter(|date| is_date(date))?;
            let version: Version = entry.version.strip_prefix('v')?.parse().ok()?;
            Some((String::from(version), date))
        })
        .collect()
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(at, byte)| {
            if at == 4 || at == 7 {
                *byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

/// npm's `dist-tags`: `latest` alone, which npm never gives a pre-release.
fn npm_latest(body: &[u8]) -> Option<Vec<Version>> {
    #[derive(Deserialize)]
    struct Tags {
        latest: String,
    }
    let tags: Tags = serde_json::from_slice(body).ok()?;
    Some(tags.latest.parse().ok().into_iter().collect())
}

/// Every stable release of `index.json`, `v24.24.0` as `24.24.0`: a pre-release parses as none.
fn node_releases(body: &[u8]) -> Option<Vec<Version>> {
    #[derive(Deserialize)]
    struct Entry {
        version: String,
    }
    let entries: Vec<Entry> = serde_json::from_slice(body).ok()?;
    let mut versions: Vec<Version> = entries
        .iter()
        .filter_map(|entry| entry.version.strip_prefix('v')?.parse().ok())
        .collect();
    versions.sort_by_key(|version| std::cmp::Reverse(*version));
    Some(versions)
}

/// 1Password's update check: its `version` is the newest release of the CLI.
fn one_password_newest(body: &[u8]) -> Option<Vec<Version>> {
    #[derive(Deserialize)]
    struct Check {
        version: String,
    }
    let check: Check = serde_json::from_slice(body).ok()?;
    Some(check.version.parse().ok().into_iter().collect())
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
    fn each_publisher_s_answer_is_read_as_its_stable_versions() {
        let v = |text: &str| text.parse::<Version>().unwrap();
        assert_eq!(
            npm_latest(br#"{"alpha":"0.0.2","latest":"0.1.17","nightly":"0.1.18-nightly.20261224.6720"}"#),
            Some(vec![v("0.1.17")])
        );
        assert_eq!(
            node_releases(br#"[{"version":"v27.0.0-alpha.0.5.0"},{"version":"v24.24.0"},{"version":"v25.1.0"},{"version":"v24.9.0"}]"#),
            Some(vec![v("25.1.0"), v("24.24.0"), v("24.9.0")])
        );
        assert_eq!(
            one_password_newest(br#"{"available":"1","version":"2.44.0","relnotes":"x"}"#),
            Some(vec![v("2.44.0")])
        );
        assert_eq!(npm_latest(b"<html>"), None);
        assert_eq!(
            host("https://app-updates.agilebits.com/check/1/0/CLI2"),
            "app-updates.agilebits.com"
        );
    }

    #[test]
    fn a_github_release_counts_without_pre_release_and_with_the_asset_mise_matches() {
        let release = |tag: &str, prerelease: bool, assets: &[&str]| GitHubRelease {
            tag_name: tag.into(),
            name: None,
            html_url: format!("https://github.com/o/r/releases/tag/{tag}"),
            published_at: None,
            body: None,
            draft: false,
            prerelease,
            assets: assets.iter().map(|name| Asset { name: (*name).into() }).collect(),
        };
        let version = |release: GitHubRelease, matching| release.stable(matching).map(|r| String::from(r.version));
        assert_eq!(
            version(release("rust-v0.180.0", false, &[]), None).as_deref(),
            Some("0.180.0")
        );
        assert_eq!(version(release("rust-v0.181.0-alpha.15", true, &[]), None), None);
        assert_eq!(
            version(release("v0.9.0-rc.2", false, &[]), None),
            None,
            "a semver pre-release"
        );
        assert_eq!(version(release("1.6.4", false, &[]), None).as_deref(), Some("1.6.4"));
        assert_eq!(
            version(release("preview-2026-12-05-47171967debc", false, &[]), None),
            None
        );
        assert_eq!(
            version(
                release("v0.91.0", false, &["sandcastle_0.91.0_linux_amd64.tar.gz"]),
                Some("sandcastle")
            )
            .as_deref(),
            Some("0.91.0")
        );
        assert_eq!(
            version(
                release("v0.92.0", false, &["kitchen-linux-amd64.tar.gz"]),
                Some("sandcastle")
            ),
            None,
            "a release without the CLI's asset is not one mise installs"
        );
    }

    #[test]
    fn a_found_date_is_kept_while_its_version_stays_listed_and_a_release_date_wins() {
        let v = |text: &str| text.parse::<Version>().unwrap();
        let first: Timestamp = "2026-12-01T10:00:00Z".parse().unwrap();
        let later: Timestamp = "2026-12-24T10:00:00Z".parse().unwrap();
        let none = BTreeMap::new();
        let once = dated(&[v("0.1.17")], &none, &BTreeMap::new(), first);
        assert_eq!(once["0.1.17"].kind, DateKind::Found);
        let again = dated(&[v("0.1.17"), v("0.1.18")], &none, &once, later);
        assert_eq!(again["0.1.17"], once["0.1.17"], "carried over");
        assert_eq!(again["0.1.18"].date, later.to_string());
        let released = released_dates(
            &Lookup::Node,
            br#"[{"version":"v24.24.0","date":"2026-12-01"},{"version":"v25.1.0","date":"<b>"},{"version":"v27.0.0-alpha.1","date":"2026-12-02"}]"#,
        );
        assert_eq!(
            released,
            BTreeMap::from([("24.24.0".to_owned(), "2026-12-01".to_owned())])
        );
        assert!(released_dates(&Lookup::Npm("t3".into()), b"[]").is_empty());
        let node = dated(&[v("24.24.0")], &released, &again, later);
        assert_eq!(node["24.24.0"].kind, DateKind::Released);
    }

    #[test]
    fn only_links_to_github_are_kept() {
        assert!(github_link("https://github.com/o/r/releases/tag/v1").is_some());
        assert!(github_link("javascript:alert(1)").is_none());
        assert!(github_link("https://github.com.evil.example/").is_none());
    }
}
