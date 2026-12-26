//! What GitHub says about a person, asked with that person's own token. Every call goes through
//! the framework's HTTP client, or, in simulated-GitHub mode, answers from the simulated person
//! the token carries.

mod accounts;
mod forks;
pub mod image_tree;
pub mod pulls;
mod rulesets;
mod simulated;
mod source;
mod target_state;
mod targets;
mod token;

use std::cell::Cell;
use std::fmt;
use std::str::FromStr;

use laravel::auth::social::Token;
use laravel::http::client::{self, PendingRequest, Response};
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

pub use self::accounts::account_type;
pub use self::forks::{SameName, same_name};
pub use self::rulesets::DefaultBranch;
pub(crate) use self::rulesets::default_branch_for_app;
pub(crate) use self::simulated::refs as simulated_refs;
pub use self::simulated::{
    SimulatedPerson, access as simulated_access, left as simulated_left, note_reach as note_simulated_reach,
    note_refs as note_simulated_refs, reach as simulated_reach, remember as remember_simulated,
    remembered as remembered_simulated, set_access as set_simulated_access, set_member as set_simulated_member,
    set_trouble as set_simulated_trouble,
};
pub use self::source::{GitHubSource, own_token_now};
pub use self::target_state::target_state;
pub use self::targets::{PullRequest, default_branch, pull_request};
pub use self::token::{
    GitHubTokenNeeded, forget_newest_token, forget_token, newest_token, remember_token, token, token_in,
};
use crate::config::github::GitHub;

/// A person as GitHub knows them.
#[derive(Debug, Clone)]
pub struct Person {
    pub id: u64,
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

/// A repository's full name, `owner/name`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Repository {
    owner: String,
    name: String,
}

impl Repository {
    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the two name one repository: GitHub compares owner and name without case.
    pub fn same_as(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner) && self.name.eq_ignore_ascii_case(&other.name)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0:?} is not a repository name of the form owner/name")]
pub struct InvalidRepository(String);

impl FromStr for Repository {
    type Err = InvalidRepository;

    fn from_str(full_name: &str) -> Result<Self, Self::Err> {
        let valid = |part: &str| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        match full_name.split_once('/') {
            Some((owner, name)) if valid(owner) && valid(name) => Ok(Self {
                owner: owner.to_owned(),
                name: name.to_owned(),
            }),
            _ => Err(InvalidRepository(full_name.to_owned())),
        }
    }
}

impl TryFrom<String> for Repository {
    type Error = InvalidRepository;

    fn try_from(full_name: String) -> Result<Self, Self::Error> {
        full_name.parse()
    }
}

impl From<Repository> for String {
    fn from(repository: Repository) -> Self {
        repository.to_string()
    }
}

impl fmt::Display for Repository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// A repository as GitHub answers about it now: its id, and the owner and name it has today. The
/// id stays when the repository is renamed or moved, and a new repository under an old name gets
/// another one. Only [`resolve`] and [`resolve_for_app`] make one, so every one comes from a
/// GitHub answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRepository {
    id: u64,
    repository: Repository,
    created_at: Timestamp,
    private: bool,
}

impl ResolvedRepository {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn repository(&self) -> &Repository {
        &self.repository
    }

    /// When GitHub says the repository was created. Nothing from before then is its own.
    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    /// Whether GitHub says the repository is private (ADR-0008, decision 22).
    pub fn is_private(&self) -> bool {
        self.private
    }
}

impl fmt::Display for ResolvedRepository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.repository.fmt(f)
    }
}

/// What a person may do with a repository, from least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepositoryAccess {
    None,
    Read,
    /// May push. GitHub's `maintain` implies it.
    Write,
    Admin,
}

/// Whether a person is an active member of an organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Membership {
    Active,
    /// Not an active member. `answer` says what GitHub answered, for the refusal page.
    Inactive {
        answer: String,
    },
}

pub async fn membership(token: &Token, org: &str) -> laravel::Result<Membership> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) if person.member && !simulated::left(&person.login).await? => {
            return Ok(Membership::Active);
        }
        Source::Simulated(_) => {
            return Ok(Membership::Inactive {
                answer: "simulated: not a member".to_owned(),
            });
        }
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct OrgMembership {
        state: String,
    }

    let response = get(&api, token, &format!("/user/memberships/orgs/{org}")).await?;
    // A token GitHub just issued and already rejects would send the person round in a loop.
    if response.status() == 401 {
        return Err(laravel::Error::msg("GitHub rejected the token it just issued"));
    }
    if hidden(&response)? {
        return Ok(Membership::Inactive {
            answer: format!("HTTP {}", response.status().as_u16()),
        });
    }
    let membership: OrgMembership = response.json()?;
    if membership.state == "active" {
        return Ok(Membership::Active);
    }

    Ok(Membership::Inactive {
        answer: format!("membership {}", membership.state),
    })
}

#[derive(Deserialize)]
struct Permissions {
    #[serde(default)]
    admin: bool,
    #[serde(default)]
    maintain: bool,
    #[serde(default)]
    push: bool,
}

impl Permissions {
    fn access(permissions: Option<Self>) -> RepositoryAccess {
        match permissions {
            Some(permissions) if permissions.admin => RepositoryAccess::Admin,
            Some(permissions) if permissions.maintain || permissions.push => RepositoryAccess::Write,
            _ => RepositoryAccess::Read,
        }
    }
}

pub async fn repository_access(token: &Token, repository: &Repository) -> laravel::Result<RepositoryAccess> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            return Ok(person.access(repository));
        }
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct Repo {
        permissions: Option<Permissions>,
    }

    let response = get(&api, token, &format!("/repos/{repository}")).await?;
    if hidden(&response)? {
        return Ok(RepositoryAccess::None);
    }
    let repo: Repo = response.json()?;

    Ok(Permissions::access(repo.permissions))
}

/// Which repository has this name now, and what the person may do with it. `None` when the
/// person cannot see a repository of that name.
pub async fn resolve(
    token: &Token,
    repository: &Repository,
) -> laravel::Result<Option<(ResolvedRepository, RepositoryAccess)>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => {
            simulated::troubled(repository).await?;
            let resolved = person.resolve(repository);
            // Simulated GitHub's only state is the token. A Box's renewal has no token, so what
            // this one says is noted for it.
            if let Some((_, access)) = &resolved {
                simulated::set_access(&person.login, repository, *access).await?;
            }

            return Ok(resolved);
        }
        Source::Live(api) => api,
    };

    let response = get(&api, token, &format!("/repos/{repository}")).await?;
    if hidden(&response)? {
        return Ok(None);
    }
    let repo: Repo = response.json()?;
    let resolved = repo.resolved()?;

    Ok(Some((resolved, Permissions::access(repo.permissions))))
}

/// GitHub's answer to `GET /repos/{owner}/{repo}`. GitHub follows a name the repository had
/// before to the repository, so `full_name` may be another name than the one asked for.
#[derive(Deserialize)]
struct Repo {
    id: u64,
    full_name: String,
    created_at: Timestamp,
    #[serde(default)]
    private: bool,
    permissions: Option<Permissions>,
}

impl Repo {
    fn resolved(&self) -> laravel::Result<ResolvedRepository> {
        Ok(ResolvedRepository {
            id: self.id,
            repository: self.full_name.parse()?,
            created_at: self.created_at,
            private: self.private,
        })
    }
}

/// Which repository has this name now, asked with a token of the Kitchen's own App, for work
/// that has no person behind it (`github_app::RepositoryReader`). `None` when GitHub answers
/// `404` or `410`: the token sees no repository of that name. Every other refusal is an error,
/// because it says nothing about the name.
pub(crate) async fn resolve_for_app(
    installation_token: &str,
    repository: &Repository,
) -> laravel::Result<Option<ResolvedRepository>> {
    let response = client::get(format!("{}/repos/{repository}", api_url()))
        .token(installation_token)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .await?;
    if matches!(response.status().as_u16(), 404 | 410) {
        return Ok(None);
    }
    if hidden(&response)? {
        return Err(laravel::Error::msg(format!(
            "GitHub answered HTTP {} to the Kitchen's App",
            response.status().as_u16()
        )));
    }

    Ok(Some(response.json::<Repo>()?.resolved()?))
}

/// The repository with GitHub's id `id`, asked with a token of the Kitchen's own App for it
/// (`GET /repositories/{id}`), so a rename or a transfer follows the id (ADR-0008, decision 24).
/// `None` when GitHub answers `404` or `410`.
pub(crate) async fn repository_by_id_for_app(
    installation_token: &str,
    id: u64,
) -> laravel::Result<Option<ResolvedRepository>> {
    let response = client::get(format!("{}/repositories/{id}", api_url()))
        .token(installation_token)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .await?;
    if matches!(response.status().as_u16(), 404 | 410) {
        return Ok(None);
    }
    if hidden(&response)? {
        return Err(laravel::Error::msg(format!(
            "GitHub answered HTTP {} to the Kitchen's App about a repository",
            response.status().as_u16()
        )));
    }

    Ok(Some(response.json::<Repo>()?.resolved()?))
}

/// Every branch and tag of the repository, each with its object id (the tag object of an
/// annotated tag, as GitHub reports it), asked with a token of the Kitchen's own App. GitHub's
/// `409` for a repository with no commit counts as none.
pub(crate) async fn refs_for_app(installation_token: &str, repository: &Repository) -> laravel::Result<Vec<GitRef>> {
    #[derive(Deserialize)]
    struct Answered {
        #[serde(rename = "ref")]
        name: String,
        object: Object,
    }
    #[derive(Deserialize)]
    struct Object {
        sha: String,
    }

    let mut refs = Vec::new();
    for kind in ["heads", "tags"] {
        let response = client::get(format!("{}/repos/{repository}/git/matching-refs/{kind}", api_url()))
            .token(installation_token)
            .accept("application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
            .user_agent(&laravel::config().app.name)
            .await?;
        if response.status().as_u16() == 409 {
            continue;
        }
        if hidden(&response)? {
            return Err(laravel::Error::msg(format!(
                "GitHub answered HTTP {} to the Kitchen's App about the refs of {repository}",
                response.status().as_u16()
            )));
        }
        refs.extend(response.json::<Vec<Answered>>()?.into_iter().map(|answered| GitRef {
            name: answered.name,
            object: answered.object.sha,
        }));
    }

    Ok(refs)
}

/// A branch or tag with the object it points at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRef {
    pub name: String,
    pub object: String,
}

/// A file on the repository's default branch, read with a token of the Kitchen's own App for
/// work that has no person behind it, such as a bake. `None` when GitHub answers `404`: the file
/// is not there.
pub(crate) async fn file_for_app(
    installation_token: &str,
    repository: &Repository,
    name: &str,
) -> laravel::Result<Option<String>> {
    let response = client::get(format!("{}/repos/{repository}/contents/{name}", api_url()))
        .token(installation_token)
        .accept("application/vnd.github.raw")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .await?;
    if response.status().as_u16() == 404 {
        return Ok(None);
    }
    if hidden(&response)? {
        return Err(laravel::Error::msg(format!(
            "GitHub answered HTTP {} to the Kitchen's App for {name} of {repository}",
            response.status().as_u16()
        )));
    }

    Ok(Some(response.text().into_owned()))
}

pub async fn can_read(token: &Token, repository: &Repository) -> laravel::Result<bool> {
    Ok(repository_access(token, repository).await? >= RepositoryAccess::Read)
}

pub async fn can_write(token: &Token, repository: &Repository) -> laravel::Result<bool> {
    Ok(repository_access(token, repository).await? >= RepositoryAccess::Write)
}

pub async fn is_admin(token: &Token, repository: &Repository) -> laravel::Result<bool> {
    Ok(repository_access(token, repository).await? == RepositoryAccess::Admin)
}

/// An issue as GitHub's issues API knows it, which lists pull requests too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub title: String,
    pub is_pull_request: bool,
    pub state: IssueState,
}

/// Where an issue or a pull request stands on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IssueState {
    Open,
    Closed,
    /// A pull request that was merged. GitHub's issues API calls it closed.
    Merged,
}

/// The repository's issue or pull request with this number, when it exists and the person may
/// read it.
pub async fn issue(token: &Token, repository: &Repository, number: u64) -> laravel::Result<Option<Issue>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => return Ok(person.issue(repository, number)),
        Source::Live(api) => api,
    };

    #[derive(Deserialize)]
    struct Answer {
        title: String,
        state: Option<String>,
        pull_request: Option<PullRequestPart>,
    }
    #[derive(Deserialize)]
    struct PullRequestPart {
        merged_at: Option<String>,
    }

    let response = get(&api, token, &format!("/repos/{repository}/issues/{number}")).await?;
    if hidden(&response)? {
        return Ok(None);
    }
    let answer: Answer = response.json()?;
    let merged = answer
        .pull_request
        .as_ref()
        .is_some_and(|pull| pull.merged_at.is_some());
    let state = match answer.state.as_deref() {
        Some("closed") if merged => IssueState::Merged,
        Some("closed") => IssueState::Closed,
        _ => IssueState::Open,
    };

    Ok(Some(Issue {
        title: answer.title,
        is_pull_request: answer.pull_request.is_some(),
        state,
    }))
}

pub async fn issue_exists(token: &Token, repository: &Repository, number: u64) -> laravel::Result<bool> {
    Ok(issue(token, repository, number).await?.is_some())
}

pub async fn branch_exists(token: &Token, repository: &Repository, branch: &str) -> laravel::Result<bool> {
    let api = match Source::of(token).await? {
        Source::Simulated(_) => return Ok(false),
        Source::Live(api) => api,
    };

    let response = get(
        &api,
        token,
        &format!("/repos/{repository}/git/ref/heads/{}", path_encoded(branch)),
    )
    .await?;

    Ok(!hidden(&response)?)
}

/// A branch name as URL path segments. A pull request's head branch may hold `#`, `%` or `?`,
/// which would otherwise end or break the path.
fn path_encoded(branch: &str) -> String {
    branch
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// A file at the repository's root on a branch, or on the default branch. `None` when the
/// repository has no such file there.
pub async fn file(
    token: &Token,
    repository: &Repository,
    name: &str,
    branch: Option<&str>,
) -> laravel::Result<Option<String>> {
    let api = match Source::of(token).await? {
        Source::Simulated(person) => return Ok(person.file(repository, name)),
        Source::Live(api) => api,
    };

    let mut request =
        get(&api, token, &format!("/repos/{repository}/contents/{name}")).accept("application/vnd.github.raw");
    if let Some(branch) = branch {
        request = request.query([("ref", branch)]);
    }
    let response = request.await?;
    if hidden(&response)? {
        return Ok(None);
    }

    Ok(Some(response.text().into_owned()))
}

/// The host of a GitHub that is not github.com, as `gh` on a Box takes it in `GH_HOST`: without
/// scheme and port, because `gh` speaks HTTPS on 443 to such a host. `None` for github.com.
pub fn enterprise_host() -> Option<String> {
    enterprise_host_of(&laravel::config().social.github_url)
}

fn enterprise_host_of(github_url: &str) -> Option<String> {
    let rest = github_url.split_once("://").map_or(github_url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();

    (!host.is_empty() && host != "github.com").then_some(host)
}

/// Whether simulated GitHub's App is installed where the repository is, from the simulated person
/// in `token`. `None` when GitHub itself answers.
pub fn simulated_app_installed(token: &Token, repository: &Repository) -> laravel::Result<Option<bool>> {
    Ok(match Source::now(token)? {
        Source::Simulated(person) => Some(person.app_installed(repository)),
        Source::Live(_) => None,
    })
}

/// Whether simulated GitHub answers instead of GitHub.
pub fn is_simulated() -> bool {
    laravel::config().section::<GitHub>().simulate_token.is_some()
}

/// GitHub's API address.
pub fn api_url() -> String {
    let config = laravel::config();
    if let Some(url) = &config.section::<GitHub>().api_url {
        return url.trim_end_matches('/').to_owned();
    }

    let web = config.social.github_url.trim_end_matches('/');
    if web == "https://github.com" {
        return "https://api.github.com".to_owned();
    }

    format!("{web}/api/v3")
}

/// Where the answers come from: GitHub's API, or the simulated person in the token.
enum Source {
    Live(String),
    Simulated(Box<SimulatedPerson>),
}

impl Source {
    /// Where a question's answer comes from, once it may be given: simulated GitHub first waits
    /// `KITCHEN_SIMULATE_GITHUB_DELAY_MS`, if set.
    async fn of(token: &Token) -> laravel::Result<Self> {
        let source = Self::now(token)?;
        let delay = laravel::config().section::<GitHub>().simulate_delay_ms;
        if let (Self::Simulated(_), Some(ms)) = (&source, delay) {
            tracing::info!(delay_ms = ms, "simulated GitHub answers");
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        }

        Ok(source)
    }

    fn now(token: &Token) -> laravel::Result<Self> {
        if laravel::config().section::<GitHub>().simulate_token.is_none() {
            return Ok(Self::Live(api_url()));
        }

        SimulatedPerson::from_token(token)
            .map(|person| Self::Simulated(Box::new(person)))
            .ok_or_else(|| laravel::Error::msg("simulated GitHub was asked with a token it did not issue"))
    }
}

/// GitHub answered with a server error.
#[derive(Debug, thiserror::Error)]
#[error("GitHub answered HTTP {0}")]
pub struct ServerError(u16);

/// Whether a question to GitHub failed for a reason that nobody who asks can bring on: no
/// response arrived (the network, a timeout), or GitHub answered with a server error. Every
/// other failure can be the token's.
pub fn is_outage(error: &laravel::Error) -> bool {
    error.is::<ServerError>() || matches!(error.downcast_ref(), Some(client::Error::Connection(_)))
}

fn get(api: &str, token: &Token, path: &str) -> PendingRequest {
    client::get(format!("{api}{path}"))
        .token(&token.access)
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
}

/// GitHub limits the rate of the token that asked. `reset` is when GitHub says the token may ask
/// again, if it said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("GitHub's rate limit is exhausted")]
pub struct RateLimited {
    pub reset: Option<Timestamp>,
}

impl RateLimited {
    /// GitHub answers a rate limit with `403` or `429`. A primary limit has
    /// `x-ratelimit-remaining: 0` and ends at `x-ratelimit-reset`, in epoch seconds. A secondary
    /// limit has `retry-after`, in seconds from now. With both, the later one counts. A secondary
    /// limit can come with neither, and then only its body names it.
    pub(crate) fn of(response: &Response) -> Option<Self> {
        #[derive(Deserialize)]
        struct Refusal {
            message: String,
        }

        let exhausted = response.header("x-ratelimit-remaining") == Some("0");
        let retry_after = response.header("retry-after");
        let named = || {
            response
                .json::<Refusal>()
                .is_ok_and(|refusal| refusal.message.to_ascii_lowercase().contains("secondary rate limit"))
        };
        match response.status().as_u16() {
            429 => {}
            403 if exhausted || retry_after.is_some() || named() => {}
            _ => return None,
        }

        let seconds = |header: Option<&str>| header.and_then(|value| value.trim().parse::<i64>().ok());
        let now = Timestamp::from(laravel::now());
        let after = seconds(retry_after).and_then(|wait| now.checked_add(wait.seconds()).ok());
        let window = seconds(response.header("x-ratelimit-reset"))
            .filter(|_| exhausted)
            .and_then(|at| Timestamp::from_second(at).ok());

        Some(Self {
            reset: after.max(window),
        })
    }

    /// How long until `reset`, when it is known and still ahead.
    pub fn seconds_left(&self) -> Option<i64> {
        let left = self.reset?.as_second() - Timestamp::from(laravel::now()).as_second();

        (left > 0).then_some(left)
    }

    /// What the person reads, on a page and in their terminal. The time is rounded up to the
    /// minute, so a try at that minute is not a moment too early, and the minutes count up to
    /// that rounded time, so the two agree. A time more than a day away is given with its date
    /// and without the minutes.
    pub fn sentence(&self) -> String {
        const USED_UP: &str = "GitHub's rate limit for your account is used up, so try again";
        let at = self
            .seconds_left()
            .and(self.reset)
            .and_then(|reset| Timestamp::from_second((reset.as_second() + 59) / 60 * 60).ok());
        let Some(at) = at else {
            return format!("{USED_UP} in a few minutes.");
        };
        let minutes = (at.as_second() - Timestamp::from(laravel::now()).as_second() + 59) / 60;
        if minutes > 24 * 60 {
            return format!("{USED_UP} after {}.", at.strftime("%Y-%m-%d %H:%M UTC"));
        }

        format!(
            "{USED_UP} after {}, in {minutes} minute{}.",
            at.strftime("%H:%M UTC"),
            if minutes == 1 { "" } else { "s" }
        )
    }
}

/// What an answer said of the hourly rate limit of the token that asked (#554).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// `x-ratelimit-remaining`.
    pub remaining: i64,
    /// `x-ratelimit-limit`.
    pub limit: i64,
    /// `x-ratelimit-reset`, when the hour's limit starts again.
    pub reset: Option<Timestamp>,
}

impl Quota {
    fn of(response: &Response) -> Option<Self> {
        let number = |name: &str| response.header(name).and_then(|value| value.trim().parse::<i64>().ok());

        Some(Self {
            remaining: number("x-ratelimit-remaining")?,
            limit: number("x-ratelimit-limit")?,
            reset: number("x-ratelimit-reset").and_then(|at| Timestamp::from_second(at).ok()),
        })
    }

    /// Whether what is left is the person's own: a fifth of the limit or less (1,000 of a
    /// person's 5,000 an hour), which a background asker never spends.
    pub fn kept(&self) -> bool {
        self.remaining <= self.limit / 5
    }
}

/// What the requests within [`counted`] spent and were told.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spent {
    /// Requests GitHub answered.
    pub requests: u32,
    /// What the last answer said of the rate limit, `None` when it said nothing.
    pub quota: Option<Quota>,
}

tokio::task_local! {
    static SPENT: Cell<Spent>;
}

/// Runs `asks` and counts the answers GitHub gave it, noting what the last one said of the
/// token's rate limit (the `pull-refresh` tick, #554). It limits nothing: the tick judges its
/// budget between asks, never within one, so an ask it starts runs as a card's does.
pub async fn counted<T>(asks: impl Future<Output = T>) -> (T, Spent) {
    SPENT
        .scope(Cell::new(Spent::default()), async {
            let answer = asks.await;
            (answer, SPENT.with(Cell::get))
        })
        .await
}

/// GitHub answers `404` for what a person may not see, and `403` when the GitHub App may not see
/// it. A rate limit is an error, not an answer. A `401` means the token no longer works, so the
/// person must sign in again. Within [`counted`] the answer is counted.
fn hidden(response: &Response) -> laravel::Result<bool> {
    let _ = SPENT.try_with(|spent| {
        spent.set(Spent {
            requests: spent.get().requests + 1,
            quota: Quota::of(response),
        })
    });
    if let Some(limited) = RateLimited::of(response) {
        return Err(limited.into());
    }
    match response.status().as_u16() {
        200..=299 => Ok(false),
        403 | 404 | 410 => Ok(true),
        401 => Err(GitHubTokenNeeded.into()),
        status @ 500..=599 => Err(ServerError(status).into()),
        status => Err(laravel::Error::msg(format!("GitHub answered HTTP {status}"))),
    }
}
