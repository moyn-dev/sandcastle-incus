//! Keep this (#613, `docs/adr/0008-link-boxes.md`, decisions 21 to 28): a Link Box's committed
//! history, pushed to an empty private repository its launcher made on GitHub. The person makes
//! the repository, the Kitchen checks it ([`check`]), and a job the Kitchen runs pushes to it
//! ([`run`]). The Box never gets a token, and `git` runs in the Kitchen alone, on a bundle the
//! Box made.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::ops::ControlFlow;
use std::path::Path;
use std::time::Duration;

use aho_corasick::AhoCorasick;
use base64::Engine as _;
use laravel::auth::social::Token;
use laravel::model::update;
use laravel::process::{OutputKind, Process, ProcessTimedOut};
use laravel::stream::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::actions::archives::Scratch;
use crate::actions::boxes::Audience;
use crate::actions::github::{self, GitRef, Repository, RepositoryAccess, ResolvedRepository};
use crate::actions::github_app::{self, BoxRepository, GrantPermissions, GrantSource, GrantedToken};
use crate::actions::job_log::{JobLog, Stream};
use crate::actions::jobs::{self, Begun, End, Start};
use crate::actions::launch::{BoxName, BoxSecrets, LINK_KIND};
use crate::actions::membership::{self, Standing};
use crate::actions::{given_secrets, owners, redact, sc};
use crate::config::keep::Keep;
use crate::config::launch::Launch;
use crate::jobs::KeepLinkBox;
use crate::models::{BoxRecord, Job, JobKind, KeptRefs, PhaseOutcome, User};

/// One attempt of a Keep job has this long, as a Launch has under its queued job's 30 minutes.
pub const KEEP_DEADLINE: Duration = Duration::from_secs(27 * 60);
/// The largest bundle the Kitchen fetches from a Box.
pub const KEEP_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// The most branches and tags one Keep pushes.
pub const KEEP_MAX_REFS: usize = 500;
/// Where the Box writes its bundle, the Kitchen's fixed path in its login user's home.
pub const BUNDLE_ON_BOX: &str = "~/.kitchen-setup/keep.bundle";
/// The seconds of a deadline's minute: 60, and less in a test of a deadline ([`set_minute`]).
#[cfg(feature = "testing")]
static MINUTE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(60);

/// Makes every deadline of a Keep that starts from now on `seconds` per minute, so a test sees a
/// deadline pass without waiting minutes. It exists only with the `testing` feature.
#[cfg(feature = "testing")]
pub fn set_minute(seconds: u32) {
    MINUTE.store(seconds, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(feature = "testing")]
fn scaled(deadline: Duration) -> Duration {
    deadline * MINUTE.load(std::sync::atomic::Ordering::SeqCst) / 60
}

#[cfg(not(feature = "testing"))]
fn scaled(deadline: Duration) -> Duration {
    deadline
}

/// How much of a command's stderr reaches the log.
const STDERR_KEPT: usize = 64 * 1024;
/// How much the bundle script may print on stdout: its few lines, and the at most 21 working trees
/// it prints (one past [`LISTED`], a literal in `BUNDLE`), fit many times over.
const BOX_PRINTS: usize = 64 * 1024;
/// How much of a `git`'s stdout the Kitchen reads: `bundle list-heads` and `for-each-ref` of
/// [`KEEP_MAX_REFS`] refs fit.
const GIT_PRINTS: usize = 1024 * 1024;
/// The Kitchen's environment variables the push phase's `git` gets when they are set, so a push
/// works behind a proxy or with a private CA. No other phase gets them.
/// curl reads `http_proxy` only in lower case, and many hosts set only the lower-case names.
const PASSED_TO_PUSH: [&str; 10] = [
    "https_proxy",
    "HTTPS_PROXY",
    "http_proxy",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
    "HTTP_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];
/// How many paths or working trees a sentence lists.
const LISTED: usize = 20;
/// `prlimit`'s bounds on every `git`: 2 GiB of file size and 4 GiB of address space.
const PRLIMIT: &str = "/usr/bin/prlimit";
const FILE_SIZE_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
const ADDRESS_SPACE_LIMIT: u64 = 4 * 1024 * 1024 * 1024;

/// Finds the directory to keep (decision 26), makes the bundle of every branch and tag at
/// [`BUNDLE_ON_BOX`] and prints what the Kitchen checks. Its one argument is the directory
/// relative to `~/link`, empty for none; it is an argument, never spliced into the script.
/// Run with `bash -s -- <directory>`. `sc connect` exits 1 whatever the command's own code was,
/// so a refusal is the line `refused <why>` on stdout.
pub const BUNDLE: &str = r#"set -uo pipefail
refuse() { printf 'refused %s\n' "$1"; exit 1; }
asked=${1:-}
bundle="$HOME/.kitchen-setup/keep.bundle"
mkdir -p "$HOME/.kitchen-setup"
rm -f "$bundle"
[ -d "$HOME/link" ] || refuse no-link
link=$(realpath -e -- "$HOME/link") || refuse no-link
top() { git -C "$1" rev-parse --show-toplevel 2>/dev/null; }
if [ -n "$asked" ]; then
  dir=$(realpath -e -- "$link/$asked" 2>/dev/null) || refuse directory
  case "$dir/" in "$link"/*) ;; *) refuse directory ;; esac
  [ "$(top "$dir")" = "$dir" ] || refuse directory
elif [ "$(top "$link")" = "$link" ]; then
  dir=$link
else
  found=()
  while IFS= read -r -d '' git; do
    tree=${git%/.git}
    [ "$(top "$tree")" = "$tree" ] && found+=("$tree")
  done < <(find "$link" -mindepth 2 -maxdepth 4 -name .git -print0 2>/dev/null | LC_ALL=C sort -z)
  [ "${#found[@]}" -gt 0 ] || refuse none
  if [ "${#found[@]}" -gt 1 ]; then
    for tree in "${found[@]:0:21}"; do printf 'tree %s\n' "${tree#"$link"/}"; done
    refuse several
  fi
  dir=${found[0]}
fi
cd "$dir" || refuse directory
if [ "$dir" = "$link" ]; then printf 'directory .\n'; else printf 'directory %s\n' "${dir#"$link"/}"; fi
[ "$(git rev-parse --is-shallow-repository)" = true ] && refuse shallow
refs=$(git for-each-ref --format='%(refname)' refs/heads refs/tags | wc -l)
[ "$refs" -gt 0 ] || refuse no-refs
git bundle create -q "$bundle" --branches --tags >&2 || refuse bundle
uncommitted=$(git status --porcelain 2>/dev/null | wc -l)
grep -qs 'filter=lfs' .gitattributes && printf 'lfs\n'
printf 'keep %s %s %s %s\n' "$(sha256sum < "$bundle" | cut -d ' ' -f 1)" "$(wc -c < "$bundle")" "$refs" "$uncommitted"
"#;

/// A directory relative to `~/link`, as the sheet gives it (decision 26). The Kitchen's check is
/// a courtesy: the Box checks it again with `realpath`, and what it sends is material either way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeepDirectory(String);

impl KeepDirectory {
    /// `None` for an empty field: the job finds the directory.
    pub fn parse(text: &str) -> Result<Option<Self>, Refused> {
        let text = text.trim().trim_end_matches('/');
        if text.is_empty() {
            return Ok(None);
        }
        let bad =
            text.starts_with('/') || text.chars().any(char::is_control) || text.split('/').any(|part| part == "..");
        if bad {
            return Err(Refused::Directory);
        }

        Ok(Some(Self(text.to_owned())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why the Kitchen starts no Keep (decision 22), a sentence for the sheet. Nothing is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    NotRunning,
    NotOwnerName,
    NotAdmitted {
        owner: String,
    },
    Directory,
    /// GitHub shows the person no such repository: the App may not be installed for its owner,
    /// so its sign-in token sees nothing there.
    Unseen {
        repository: Repository,
        install: Option<String>,
    },
    NotInstalled {
        repository: Repository,
        install: Option<String>,
    },
    CannotPush {
        repository: Repository,
    },
    NotPrivate {
        repository: Repository,
    },
    Token(String),
    NotEmpty {
        repository: Repository,
    },
}

impl Refused {
    /// The sheet's field the sentence belongs to.
    pub fn field(&self) -> &'static str {
        match self {
            Self::Directory => "directory",
            _ => "repository",
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let install = |install: &Option<String>| match install {
            Some(link) => format!("Install the Kitchen's GitHub App for its owner at {link}"),
            None => "An operator must set up the Kitchen's GitHub App".to_owned(),
        };
        match self {
            Self::NotRunning => f.write_str("The Box is not running. Keep reads from the running Box: start it first."),
            Self::NotOwnerName => f.write_str("Type the repository as owner/name."),
            Self::NotAdmitted { owner } => write!(f, "This Kitchen does not keep work in {owner}'s repositories."),
            Self::Directory => f.write_str(
                "The directory is a path inside ~/link, such as myproject: no leading /, no .. and no control character.",
            ),
            Self::Unseen { repository, install: link } => write!(
                f,
                "GitHub shows you no repository {repository}. {}, or the repository does not exist.",
                install(link)
            ),
            Self::NotInstalled { repository, install: link } => write!(
                f,
                "The Kitchen's GitHub App is not installed for {repository}. {}.",
                install(link)
            ),
            Self::CannotPush { repository } => write!(f, "You cannot push to {repository}."),
            Self::NotPrivate { repository } => write!(
                f,
                "{repository} is not private. Keep pushes only to a private repository: make it private on GitHub, or make a new one."
            ),
            Self::Token(why) => f.write_str(why),
            Self::NotEmpty { repository } => write!(
                f,
                "{repository} has a branch or a tag already. Keep pushes only to an empty repository: make a new one without a README, licence or .gitignore."
            ),
        }
    }
}

/// What the checks found: the repository by GitHub's answer, and the sheet's directory.
#[derive(Debug, Clone)]
pub struct Checked {
    pub repository: ResolvedRepository,
    pub directory: Option<KeepDirectory>,
}

/// Decision 22's checks, in its order, for the launcher of a Link Box (the caller found the
/// record with `launchers_box`). `token` is the person's own sign-in token.
pub async fn check(
    user: &User,
    record: &BoxRecord,
    token: &Token,
    repository: &str,
    directory: &str,
) -> laravel::Result<Result<Checked, Refused>> {
    if record.kind != LINK_KIND {
        return Err(laravel::abort(404));
    }
    let machines = sc::machines().await?;
    let running = machines
        .iter()
        .any(|machine| machine.name == record.machine && machine.state == sc::MachineState::Running);
    if !running {
        return Ok(Err(Refused::NotRunning));
    }
    let Ok(named) = repository.trim().parse::<Repository>() else {
        return Ok(Err(Refused::NotOwnerName));
    };
    if !owners::admits(named.owner()) {
        return Ok(Err(Refused::NotAdmitted {
            owner: named.owner().to_owned(),
        }));
    }
    let directory = match KeepDirectory::parse(directory) {
        Ok(directory) => directory,
        Err(refused) => return Ok(Err(refused)),
    };

    let Some((resolved, access)) = github::resolve(token, &named).await? else {
        return Ok(Err(Refused::Unseen {
            repository: named,
            install: github_app::install_link().await?,
        }));
    };
    let repository = resolved.repository().clone();
    if access < RepositoryAccess::Write {
        return Ok(Err(Refused::CannotPush { repository }));
    }
    if !resolved.is_private() {
        return Ok(Err(Refused::NotPrivate { repository }));
    }
    let installed = match github::simulated_app_installed(token, &repository)? {
        Some(installed) => installed,
        None => github_app::installed_on(&repository).await?,
    };
    if !installed {
        return Ok(Err(Refused::NotInstalled {
            repository,
            install: github_app::install_link().await?,
        }));
    }

    let source = GrantSource::new(user).await?;
    let read = match mint(&source, resolved.id(), resolved.repository(), Access::Read).await? {
        Ok(read) => read,
        Err(why) => return Ok(Err(Refused::Token(why))),
    };
    if !source.refs(&read.token, &read.repository).await?.is_empty() {
        return Ok(Err(Refused::NotEmpty { repository }));
    }

    Ok(Ok(Checked {
        repository: resolved,
        directory,
    }))
}

/// Starts the Keep job on the Box and queues it. `Start::Busy` when the Box has an unfinished
/// job already.
pub async fn start(user: &User, record: &BoxRecord, checked: Checked) -> laravel::Result<Start> {
    let started = jobs::start(JobKind::Keep, &record.name()?, "", "", user, Audience::LauncherAlone).await?;
    let Start::Started(mut job) = started else {
        return Ok(started);
    };
    job.kept_repository_id = Some(checked.repository.id());
    job.kept_repository = Some(lower(checked.repository.repository()));
    let queued = async {
        update!(Job::query().filter(Job::id.eq(job.id)) {
            kept_repository_id: job.kept_repository_id,
            kept_repository: job.kept_repository.clone(),
        })
        .await?;
        KeepLinkBox {
            job: job.clone(),
            directory: checked.directory,
        }
        .dispatch()
        .await
    }
    .await;
    if let Err(error) = queued {
        jobs::end(&job, End::failed(None, "The Kitchen could not queue the Keep.")).await?;
        return Err(error);
    }

    Ok(Start::Started(job))
}

/// The repository of each Box's newest Keep that ended done, by the Box's ID (decision 27): a
/// Link Box's name can come back after a delete. One query for every card of a frame.
pub async fn kept_in(box_ids: Vec<u64>) -> laravel::Result<HashMap<u64, String>> {
    if box_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let done = Job::query()
        .filter(Job::box_id.is_in(box_ids) & Job::kind.eq(JobKind::Keep) & Job::state.eq(crate::models::JobState::Done))
        .order_by(Job::id.desc())
        .get()
        .await?;
    let mut kept = HashMap::new();
    for job in done {
        if let (Some(box_id), Some(repository)) = (job.box_id, job.kept_repository) {
            kept.entry(box_id).or_insert(repository);
        }
    }

    Ok(kept)
}

/// What a Link Box's card offers its launcher (decisions 21 and 27): GitHub's new-repository page,
/// prefilled, and the repository the newest Keep that ended done pushed to.
#[derive(Debug, Clone, Serialize)]
pub struct Offer {
    pub new_repository_url: String,
    pub kept: Option<KeptIn>,
}

#[derive(Debug, Clone, Serialize)]
pub struct KeptIn {
    pub repository: String,
    pub url: String,
}

/// GitHub's description takes 350 characters.
const DESCRIPTION_CHARS: usize = 300;

/// `kept` is the Box's entry of [`kept_in`].
pub fn offer(record: &BoxRecord, link: &str, kept: Option<String>) -> Offer {
    let description: String = format!("Kept from a Link Box for {link}")
        .chars()
        .take(DESCRIPTION_CHARS)
        .collect();
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("name", &record.machine)
        .append_pair("visibility", "private")
        .append_pair("description", &description)
        .finish();
    let kept = kept.map(|repository| KeptIn {
        url: repository_url(&repository),
        repository,
    });

    Offer {
        new_repository_url: format!("{}/new?{query}", github_web()),
        kept,
    }
}

/// GitHub's page of a repository the Kitchen kept into.
pub fn repository_url(repository: &str) -> String {
    format!("{}/{repository}", github_web())
}

fn github_web() -> String {
    laravel::config().social.github_url.trim_end_matches('/').to_owned()
}

fn lower(repository: &Repository) -> String {
    repository.to_string().to_ascii_lowercase()
}

#[derive(Clone, Copy)]
enum Access {
    Read,
    Write,
}

/// A token of the App for the one repository id (decision 23), `contents` at `access` and
/// `metadata: read`. `Err` is the sentence of a refusal.
async fn mint(
    source: &GrantSource,
    id: u64,
    name: &Repository,
    access: Access,
) -> laravel::Result<Result<GrantedToken, String>> {
    let word = match access {
        Access::Read => "contents:read",
        Access::Write => "contents:write",
    };
    let permissions = GrantPermissions::parse([word]).expect("contents is grantable");

    Ok(source
        .mint(BoxRepository { id, name }, &permissions)
        .await?
        .map_err(|refused| refused.to_string()))
}

/// How a phase went wrong.
enum Failure {
    /// An expected failure: the job ends failed with the sentence, and the queue does not try
    /// again.
    Stopped(String),
    /// Something unexpected: the queue's second attempt starts again at phase 1.
    Error(laravel::Error),
}

impl<E: Into<laravel::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Self::Error(error.into())
    }
}

fn stop<T>(sentence: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::Stopped(sentence.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Check,
    Bundle,
    Fetch,
    Verify,
    Push,
}

impl Phase {
    fn number(self) -> u32 {
        match self {
            Self::Check => 1,
            Self::Bundle => 2,
            Self::Fetch => 3,
            Self::Verify => 4,
            Self::Push => 5,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Bundle => "bundle",
            Self::Fetch => "fetch",
            Self::Verify => "verify",
            Self::Push => "push",
        }
    }

    /// Together 25 minutes, inside [`KEEP_DEADLINE`].
    fn minutes(self) -> u64 {
        match self {
            Self::Check => 1,
            Self::Bundle => 3,
            Self::Fetch => 8,
            Self::Verify => 5,
            Self::Push => 8,
        }
    }

    fn deadline(self) -> Duration {
        scaled(Duration::from_secs(self.minutes() * 60))
    }

    fn too_long(self, url: &str) -> String {
        match self {
            Self::Push => format!(
                "The push phase did not finish in {} minutes. GitHub may have taken the push already: look at {url} before you keep again.",
                self.minutes()
            ),
            _ => format!(
                "The {} phase did not finish in {} minutes, so nothing was pushed. Keep again.",
                self.name(),
                self.minutes()
            ),
        }
    }
}

/// What the job learned on its way, for the phases after.
struct Keeping {
    job: Job,
    record: BoxRecord,
    name: BoxName,
    repository: ResolvedRepository,
    directory: Option<KeepDirectory>,
    source: GrantSource,
    scratch: Option<Scratch>,
    bundled: Option<Bundled>,
    refs: Vec<GitRef>,
}

/// What the Box said of its bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bundled {
    directory: String,
    sha256: String,
    bytes: u64,
    uncommitted: u64,
}

/// How the phases ended when nothing failed.
enum Kept {
    Pushed,
    /// An earlier attempt pushed every ref, and the job had nothing left to do.
    Earlier,
}

/// Runs one attempt of a Keep job and records how it ended.
pub async fn run(job: Job, directory: Option<KeepDirectory>) -> laravel::Result<()> {
    let Some(begun) = jobs::begin(&job).await? else {
        return Ok(());
    };
    // The queue's copy is as old as the dispatch: `kept_refs` of an earlier attempt is in the row.
    let Some(job) = Job::find(job.id).await? else {
        jobs::end(
            &job,
            End::failed(None, "The Keep's job is gone, so nothing was pushed."),
        )
        .await?;
        return Ok(());
    };
    let mut log = JobLog::open(&job);
    if begun == Begun::Again {
        log.say("The Kitchen was interrupted during this Keep. It runs again from the start.")
            .await?;
    }
    let url = job
        .kept_repository
        .as_deref()
        .map(repository_url)
        .unwrap_or_else(github_web);

    let kept = match tokio::time::timeout(scaled(KEEP_DEADLINE), keep(&job, directory, &mut log)).await {
        Ok(kept) => kept,
        Err(_) => stop(format!(
            "The Keep took longer than {} minutes and was stopped. Look at {url} before you keep again.",
            KEEP_DEADLINE.as_secs() / 60
        )),
    };
    match kept {
        Ok(_) => {
            log.end(PhaseOutcome::Done).await?;
            jobs::end(&job, End::done()).await?;
            Ok(())
        }
        Err(Failure::Stopped(sentence)) => {
            log.say(format!("!! {sentence}")).await?;
            log.end(PhaseOutcome::Failed).await?;
            jobs::end(&job, End::failed(None, sentence)).await?;
            Ok(())
        }
        Err(Failure::Error(error)) => {
            log.say(format!("error: {}", redact::redact(&error.to_string())))
                .await?;
            log.end(PhaseOutcome::Failed).await?;
            Err(error)
        }
    }
}

async fn keep(job: &Job, directory: Option<KeepDirectory>, log: &mut JobLog) -> Result<Kept, Failure> {
    log.begin(Phase::Check.number(), Phase::Check.name()).await?;
    let checked = async {
        let mut keeping = check_again(job, directory, log).await?;
        let earlier = earlier(&mut keeping, log).await?;
        Ok((keeping, earlier))
    };
    let (mut keeping, earlier) = within(Phase::Check, "", checked).await?;
    if earlier {
        return Ok(Kept::Earlier);
    }
    let url = repository_url(&lower(keeping.repository.repository()));

    for phase in [Phase::Bundle, Phase::Fetch, Phase::Verify, Phase::Push] {
        log.end(PhaseOutcome::Done).await?;
        log.begin(phase.number(), phase.name()).await?;
        match phase {
            Phase::Bundle => within(phase, &url, bundle(&mut keeping, log)).await?,
            Phase::Fetch => within(phase, &url, fetch(&mut keeping, log)).await?,
            Phase::Verify => within(phase, &url, verify(&mut keeping, log)).await?,
            Phase::Push => within(phase, &url, push(&mut keeping, log)).await?,
            Phase::Check => unreachable!("the check runs first"),
        }
    }

    Ok(Kept::Pushed)
}

/// The phase, stopped at its deadline as an expected failure.
async fn within<T>(phase: Phase, url: &str, work: impl Future<Output = Result<T, Failure>>) -> Result<T, Failure> {
    match tokio::time::timeout(phase.deadline(), work).await {
        Ok(done) => done,
        Err(_) => stop(phase.too_long(url)),
    }
}

/// Phase 1's first half: the Box is still a Link Box of the same launcher, who is still served,
/// and the repository, found by its id, is private and theirs to push to.
async fn check_again(job: &Job, directory: Option<KeepDirectory>, log: &mut JobLog) -> Result<Keeping, Failure> {
    let record = match job.box_id {
        Some(id) => BoxRecord::find(id).await?,
        None => None,
    };
    let Some(record) = record.filter(|record| record.machine == job.machine) else {
        return stop("The Box's record is gone, so there is nothing to keep.");
    };
    if record.kind != LINK_KIND || record.user_id != job.user_id {
        return stop("Only a Link Box's launcher keeps it.");
    }
    let Some(launcher) = User::find(record.user_id).await? else {
        return stop("The Box's launcher is gone, so there is nothing to keep.");
    };
    if !matches!(membership::standing(&launcher).await?, Standing::Served) {
        return stop("You are no longer admitted to this Kitchen, so nothing was pushed.");
    }
    let (Some(id), Some(named)) = (job.kept_repository_id, job.kept_repository.as_deref()) else {
        return stop("The job names no repository, so nothing was pushed.");
    };
    let named: Repository = named.parse()?;

    let mut source = GrantSource::new(&launcher).await?;
    let read = minted(&source, id, &named, Access::Read).await?;
    let Some(repository) = source.repository_by_id(&read.token, id).await? else {
        return stop(format!(
            "GitHub no longer shows the repository {named} to the Kitchen's GitHub App, so nothing was pushed."
        ));
    };
    if !repository.is_private() {
        return stop(format!(
            "{} is not private any more, so nothing was pushed.",
            repository.repository()
        ));
    }
    if source.launcher_access(repository.repository(), &launcher).await? < RepositoryAccess::Write {
        return stop(format!(
            "You cannot push to {} any more, so nothing was pushed.",
            repository.repository()
        ));
    }
    log.say(format!("Keeping into {}.", repository.repository())).await?;
    update!(Job::query().filter(Job::id.eq(job.id)) {
        kept_repository: Some(lower(repository.repository())),
    })
    .await?;

    Ok(Keeping {
        job: job.clone(),
        name: record.name()?,
        record,
        repository,
        directory,
        source,
        scratch: None,
        bundled: None,
        refs: Vec::new(),
    })
}

/// Phase 1's second half, the retry rule: an empty repository goes on (`false`); one that holds
/// exactly what an earlier attempt of this job pushed, and perhaps more since, ends the job done
/// (`true`); anything else is "no longer empty".
async fn earlier(keeping: &mut Keeping, log: &mut JobLog) -> Result<bool, Failure> {
    let read = minted(
        &keeping.source,
        keeping.repository.id(),
        keeping.repository.repository(),
        Access::Read,
    )
    .await?;
    let now = keeping
        .source
        .refs(&read.token, keeping.repository.repository())
        .await?;
    if now.is_empty() {
        return Ok(false);
    }
    let pushed = keeping
        .job
        .kept_refs
        .as_ref()
        .map(|kept| kept.0.as_slice())
        .unwrap_or_default();
    if !pushed.is_empty() && pushed.iter().all(|kept| now.contains(kept)) {
        log.say(format!(
            "An earlier attempt of this Keep pushed {}. Nothing is left to do.",
            branches(pushed)
        ))
        .await?;
        return Ok(true);
    }

    stop(format!(
        "{} is no longer empty, so nothing was pushed. Keep into a new empty repository.",
        keeping.repository.repository()
    ))
}

async fn minted(source: &GrantSource, id: u64, name: &Repository, access: Access) -> Result<GrantedToken, Failure> {
    match mint(source, id, name, access).await? {
        Ok(token) => Ok(token),
        Err(why) => stop(format!("{why} Nothing was pushed.")),
    }
}

/// Phase 2: the Box makes the bundle.
async fn bundle(keeping: &mut Keeping, log: &mut JobLog) -> Result<(), Failure> {
    // `sc connect` starts a stopped Machine: a Box that stopped since the POST stays stopped.
    let running = sc::machines()
        .await?
        .iter()
        .any(|machine| machine.name == keeping.record.machine && machine.state == sc::MachineState::Running);
    if !running {
        return stop(Refused::NotRunning.to_string());
    }
    let asked = keeping
        .directory
        .as_ref()
        .map(KeepDirectory::as_str)
        .unwrap_or_default();
    let command = format!("bash -s -- {}", sc::single_quoted(asked));
    let process = sc::connect(&keeping.name, &command)?
        .input(BUNDLE)
        .timeout(Phase::Bundle.deadline());
    let mut printed = Vec::new();
    let ran = streamed(process, Phase::Bundle, "", log, |bytes| {
        at_most(&mut printed, bytes, BOX_PRINTS)
    })
    .await?;
    let Streamed::Exited(exit) = ran else {
        remove_bundle(&keeping.name).await;
        return stop(format!(
            "The Box printed more than {} KiB while it made the bundle, so nothing was pushed.",
            BOX_PRINTS / 1024
        ));
    };
    let said = Said::of(&String::from_utf8_lossy(&printed));
    match said.refused.as_deref() {
        None if exit == Some(0) => {}
        Some("no-link") => return stop("The Box has no ~/link, so there is nothing to keep."),
        Some("directory") => {
            return stop(format!(
                "~/link/{asked} is not the top of a git working tree inside ~/link. Name another directory in the sheet."
            ));
        }
        Some("none") => {
            return stop(
                "No git working tree is under ~/link. Ask the agent to commit its work in a repository under ~/link, then keep again.",
            );
        }
        Some("several") => {
            return stop(format!(
                "Several git working trees are under ~/link: {}{}. Name one in the sheet's directory field.",
                listed(&said.trees[..said.trees.len().min(LISTED)]),
                if said.trees.len() > LISTED { " and more" } else { "" }
            ));
        }
        Some("shallow") => {
            return stop(
                "The repository on the Box is shallow, so its history is not all there. Ask the agent to run git fetch --unshallow, then keep again.",
            );
        }
        Some("no-refs") => {
            return stop(
                "The repository on the Box has no branch and no tag. Ask the agent to commit, then keep again.",
            );
        }
        _ => return stop("The bundle could not be made on the Box: see the log. Nothing was pushed."),
    }
    let Some(bundled) = said.bundled else {
        return stop("The Box did not say what it bundled, so nothing was pushed.");
    };
    log.say(format!(
        "Bundled ~/link/{}: {} refs, {} bytes, {} uncommitted paths left out.",
        redact::redact(&bundled.directory),
        said.refs,
        bundled.bytes,
        bundled.uncommitted
    ))
    .await?;
    if said.lfs {
        log.say(
            "The repository's .gitattributes names filter=lfs: LFS objects are not in a bundle, so they are not kept.",
        )
        .await?;
    }
    if bundled.bytes > KEEP_MAX_BYTES {
        remove_bundle(&keeping.name).await;
        return stop(too_large());
    }
    keeping.bundled = Some(bundled);

    Ok(())
}

/// What the bundle script printed on stdout. The Box is the stranger's, so every line is read
/// as material.
#[derive(Default)]
struct Said {
    refused: Option<String>,
    bundled: Option<Bundled>,
    refs: u64,
    trees: Vec<String>,
    lfs: bool,
}

impl Said {
    fn of(stdout: &str) -> Self {
        let mut said = Self::default();
        let mut directory = String::new();
        for line in stdout.lines() {
            if let Some(why) = line.strip_prefix("refused ") {
                said.refused = Some(why.to_owned());
            } else if let Some(tree) = line.strip_prefix("tree ") {
                said.trees.push(redact::redact(tree));
            } else if let Some(at) = line.strip_prefix("directory ") {
                directory = at.to_owned();
            } else if line == "lfs" {
                said.lfs = true;
            } else if let Some(fields) = line.strip_prefix("keep ") {
                let fields: Vec<&str> = fields.split(' ').collect();
                let [sha256, bytes, refs, uncommitted] = fields[..] else {
                    continue;
                };
                let hex = sha256.len() == 64 && sha256.bytes().all(|byte| byte.is_ascii_hexdigit());
                let (Ok(bytes), Ok(refs), Ok(uncommitted)) = (bytes.parse(), refs.parse(), uncommitted.parse()) else {
                    continue;
                };
                if hex {
                    said.refs = refs;
                    said.bundled = Some(Bundled {
                        directory: directory.clone(),
                        sha256: sha256.to_ascii_lowercase(),
                        bytes,
                        uncommitted,
                    });
                }
            }
        }

        said
    }
}

fn too_large() -> String {
    format!(
        "The bundle is larger than {} MiB, so nothing was pushed.",
        KEEP_MAX_BYTES / 1024 / 1024
    )
}

/// Phase 3: the bundle streams into a scratch directory, stopped past [`KEEP_MAX_BYTES`]. The
/// Box's sha256 and size are compared as a check that the transfer arrived whole, not as a
/// guard: the Box made both numbers.
async fn fetch(keeping: &mut Keeping, log: &mut JobLog) -> Result<(), Failure> {
    let bundled = keeping.bundled.clone().expect("the bundle phase ran");
    let scratch = Scratch::new(&format!("keep-{}", keeping.job.id))?;
    let fetched = fetch_into(&keeping.name, &scratch.path("keep.bundle"), log).await;
    remove_bundle(&keeping.name).await;
    let arrived = fetched?;
    if arrived.sha256 != bundled.sha256 || arrived.bytes != bundled.bytes {
        return stop(format!(
            "The bundle did not arrive whole ({} of {} bytes, or another sha256), so nothing was pushed. Keep again.",
            arrived.bytes, bundled.bytes
        ));
    }
    log.say(format!("Fetched the bundle, {} bytes.", arrived.bytes)).await?;
    keeping.scratch = Some(scratch);

    Ok(())
}

struct Arrived {
    sha256: String,
    bytes: u64,
}

async fn fetch_into(name: &BoxName, path: &Path, log: &mut JobLog) -> Result<Arrived, Failure> {
    let mut running = sc::connect(name, &format!("cat {BUNDLE_ON_BOX}"))?
        .timeout(Phase::Fetch.deadline())
        .quietly()
        .start()?;
    let mut chunks = running.chunks();
    let mut file = tokio::fs::File::create(path).await?;
    let mut hasher = Sha256::new();
    let mut bytes: u64 = 0;
    let mut errors = Capped::default();
    while let Some(output) = chunks.next().await {
        if output.kind() == OutputKind::Stderr {
            errors.add(output.bytes());
            continue;
        }
        bytes += output.bytes().len() as u64;
        if bytes > KEEP_MAX_BYTES {
            drop(chunks);
            drop(running);
            stderr(log, &errors.text()).await?;
            return stop(too_large());
        }
        hasher.update(output.bytes());
        file.write_all(output.bytes()).await?;
    }
    drop(chunks);
    file.flush().await?;
    let exit = match running.wait().await {
        Ok(result) => result.exit_code(),
        Err(error) if error.is::<ProcessTimedOut>() => return stop(Phase::Fetch.too_long("")),
        Err(error) => return Err(error.into()),
    };
    stderr(log, &errors.text()).await?;
    if exit != Some(0) {
        return stop("The bundle could not be fetched from the Box, so nothing was pushed. Keep again.");
    }

    Ok(Arrived {
        sha256: hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect(),
        bytes,
    })
}

/// Removes the Box's bundle file, best effort. What the Box prints is not read, so none of it is
/// kept in memory.
async fn remove_bundle(name: &BoxName) {
    let Ok(process) = sc::connect(name, &format!("rm -f {BUNDLE_ON_BOX}")) else {
        return;
    };
    if let Ok(mut running) = process.timeout(Duration::from_secs(60)).quietly().start() {
        drop(running.chunks());
        let _ = running.wait().await;
    }
}

/// Phase 4: the Kitchen reads the bundle into a bare repository of its own and checks it before
/// anything leaves.
async fn verify(keeping: &mut Keeping, log: &mut JobLog) -> Result<(), Failure> {
    let scratch = keeping.scratch.as_ref().expect("the fetch phase ran");
    let git = Git::new(scratch.dir(), Phase::Verify, "");
    let bundle = scratch.path("keep.bundle");
    let bundle = bundle.to_string_lossy().into_owned();
    let repo = scratch.path("repo.git").to_string_lossy().into_owned();
    let git_dir = format!("--git-dir={repo}");

    let init = git.run(&["init", "--bare", "--quiet", &repo], &[], log).await?;
    if !init.ok() {
        return Err(laravel::Error::msg("git init --bare failed in the Kitchen").into());
    }
    let heads = git.run(&[&git_dir, "bundle", "list-heads", &bundle], &[], log).await?;
    if !heads.ok() {
        return stop("The bundle is not one git can read, so nothing was pushed.");
    }
    let listed_refs = heads
        .stdout
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, name)| name))
        .filter(|name| name.starts_with("refs/heads/") || name.starts_with("refs/tags/"))
        .count();
    if listed_refs > KEEP_MAX_REFS {
        return stop(format!(
            "The work has {listed_refs} branches and tags, more than the {KEEP_MAX_REFS} one Keep pushes."
        ));
    }

    let fetched = git
        .run(
            &[
                &git_dir,
                "fetch",
                "--quiet",
                "--no-write-fetch-head",
                &bundle,
                "+refs/heads/*:refs/heads/*",
                "+refs/tags/*:refs/tags/*",
            ],
            &[
                ("transfer.fsckObjects".to_owned(), "true".to_owned()),
                ("protocol.file.allow".to_owned(), "always".to_owned()),
            ],
            log,
        )
        .await?;
    if !fetched.ok() {
        return stop("The bundle did not pass git's checks, so nothing was pushed.");
    }

    let found = git
        .run(
            &[
                &git_dir,
                "for-each-ref",
                "--format=%(objectname) %(refname)",
                "refs/heads",
                "refs/tags",
            ],
            &[],
            log,
        )
        .await?;
    if !found.ok() {
        return Err(laravel::Error::msg("git for-each-ref failed in the Kitchen").into());
    }
    let refs: Vec<GitRef> = found
        .stdout
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(object, name)| GitRef {
            name: name.to_owned(),
            object: object.to_owned(),
        })
        .collect();
    if refs.len() > KEEP_MAX_REFS {
        return stop(format!(
            "The work has {} branches and tags, more than the {KEEP_MAX_REFS} one Keep pushes.",
            refs.len()
        ));
    }
    if !refs.iter().any(|kept| kept.name.starts_with("refs/heads/")) {
        return stop("The work has no branch, so nothing was pushed. Ask the agent to commit on a branch.");
    }
    let not_commits = not_commits(&git, &git_dir, &refs, log).await?;
    if !not_commits.is_empty() {
        return stop(format!(
            "A branch or tag of the work points at no commit ({}), so nothing was pushed. Ask the agent to delete it or point it at a commit.",
            listed(&not_commits)
        ));
    }

    let mut arguments = vec![
        git_dir.as_str(),
        "log",
        "--full-history",
        "-m",
        "--name-only",
        "--format=",
    ];
    arguments.extend(refs.iter().map(|kept| kept.name.as_str()));
    arguments.extend(["--", ".github/workflows"]);
    let mut workflows = Paths::default();
    let history = git
        .stream(git.command(&arguments, &[]), log, |bytes| workflows.add(bytes))
        .await?;
    match history {
        Streamed::Exited(Some(0)) | Streamed::Stopped => {}
        Streamed::Exited(_) => return Err(laravel::Error::msg("git log failed in the Kitchen").into()),
        Streamed::Flooded => return stop(git.printed_too_much()),
    }
    let found = workflows.finish();
    if !found.is_empty() {
        let shown: Vec<String> = found.iter().take(LISTED).map(|path| redact::redact(path)).collect();
        let mut paths = listed(&shown);
        if found.len() > LISTED {
            paths.push_str(" and more");
        }
        return stop(format!(
            "The work's history touches .github/workflows/ ({paths}), which the Kitchen does not push. Ask the agent to put the files without .github/workflows/ into a new repository of their own under ~/link, with a fresh history, and keep that directory."
        ));
    }

    if holds_a_secret(&git, &git_dir, keeping, log).await? {
        return stop(
            "The work holds a secret of this Box, so nothing was pushed. Ask the agent to remove it from the history.",
        );
    }

    update!(Job::query().filter(Job::id.eq(keeping.job.id)) {
        kept_refs: Some(KeptRefs(refs.clone())),
    })
    .await?;
    log.say(format!("Verified {}.", branches(&refs))).await?;
    keeping.refs = refs;

    Ok(())
}

/// The refs whose object, with every tag peeled, is not a commit: `git log` cannot start from a
/// tree or a blob, and GitHub would show such a tag as nothing a person can check out.
async fn not_commits(git: &Git<'_>, git_dir: &str, refs: &[GitRef], log: &mut JobLog) -> Result<Vec<String>, Failure> {
    let asked: String = refs.iter().map(|kept| format!("{}^{{}}\n", kept.name)).collect();
    let process = git
        .command(&[git_dir, "cat-file", "--batch-check=%(objecttype)"], &[])
        .input(asked);
    let types = git.read(process, log).await?;
    if !types.ok() {
        return Err(laravel::Error::msg("git cat-file --batch-check failed in the Kitchen").into());
    }
    let types: Vec<&str> = types.stdout.lines().collect();
    if types.len() != refs.len() {
        return Err(laravel::Error::msg("git cat-file --batch-check answered another number of lines").into());
    }

    Ok(refs
        .iter()
        .zip(types)
        .filter(|(_, kind)| *kind != "commit")
        .map(|(kept, _)| redact::redact(&kept.name))
        .collect())
}

/// Up to one past [`LISTED`] distinct paths of `git log --name-only`, read as it streams: the log of a few
/// MB of bundle can be gigabytes long, so it is never held whole.
#[derive(Default)]
struct Paths {
    found: BTreeSet<String>,
    line: Vec<u8>,
}

impl Paths {
    /// The longest path kept; git takes longer ones, and the sentence needs none of them whole.
    const LONGEST: usize = 4096;

    /// `Break` once one path past [`LISTED`] is found, which says there are more.
    fn add(&mut self, bytes: &[u8]) -> ControlFlow<()> {
        for &byte in bytes {
            if byte != b'\n' {
                if self.line.len() < Self::LONGEST {
                    self.line.push(byte);
                }
                continue;
            }
            self.end_line();
            if self.found.len() > LISTED {
                return ControlFlow::Break(());
            }
        }

        ControlFlow::Continue(())
    }

    fn end_line(&mut self) {
        let line = String::from_utf8_lossy(&self.line).trim().to_owned();
        if !line.is_empty() {
            self.found.insert(line);
        }
        self.line.clear();
    }

    fn finish(mut self) -> Vec<String> {
        if self.found.len() <= LISTED {
            self.end_line();
        }

        self.found.into_iter().take(LISTED + 1).collect()
    }
}

/// Whether any object of the bare repository holds the Box's model proxy key or its read
/// secret (decision 11), plain or as bash quotes it. A courtesy, not a guard: it keeps the
/// shared link proxy key out of a repository by mistake. The objects stream through
/// `git cat-file --batch`; no value reaches the log.
async fn holds_a_secret(git: &Git<'_>, git_dir: &str, keeping: &Keeping, log: &mut JobLog) -> Result<bool, Failure> {
    let mut secrets = BoxSecrets::default();
    let given = given_secrets::of_box(&keeping.record.machine, keeping.record.created_at).await?;
    let config = laravel::config();
    let proxy_key = config.section::<Launch>().link_proxy_api_key.clone();
    for value in given.into_iter().chain(proxy_key) {
        if value.trim().len() >= 8 {
            secrets.set("SECRET", value);
        }
    }
    let needles: Vec<&str> = secrets.values().collect();
    if needles.is_empty() {
        return Ok(false);
    }
    let longest = needles.iter().map(|needle| needle.len()).max().unwrap_or(1);
    let finder = AhoCorasick::new(&needles)?;

    let mut window: Vec<u8> = Vec::new();
    let process = git.command(
        &[git_dir, "cat-file", "--batch-all-objects", "--batch", "--unordered"],
        &[],
    );
    let read = git
        .stream(process, log, |bytes| {
            window.extend_from_slice(bytes);
            if finder.is_match(&window) {
                return ControlFlow::Break(());
            }
            let keep = window.len().saturating_sub(longest - 1);
            window.drain(..keep);
            ControlFlow::Continue(())
        })
        .await?;

    match read {
        Streamed::Stopped => Ok(true),
        Streamed::Exited(Some(0)) => Ok(false),
        Streamed::Exited(_) => Err(laravel::Error::msg("git cat-file failed in the Kitchen").into()),
        Streamed::Flooded => stop(git.printed_too_much()),
    }
}

/// Phase 5: the write token is minted, the repository is checked again, and `git push
/// --atomic` sends every verified ref, each only where none is. Under simulated GitHub nothing
/// is pushed (decision 28).
async fn push(keeping: &mut Keeping, log: &mut JobLog) -> Result<(), Failure> {
    let write = minted(
        &keeping.source,
        keeping.repository.id(),
        keeping.repository.repository(),
        Access::Write,
    )
    .await?;
    let named = write.repository.clone();
    let url = repository_url(&lower(&named));
    match keeping
        .source
        .repository_by_id(&write.token, keeping.repository.id())
        .await?
    {
        Some(now) if now.is_private() => {}
        Some(_) => return stop(format!("{named} is not private any more, so nothing was pushed.")),
        None => return stop(format!("GitHub no longer shows {named}, so nothing was pushed.")),
    }
    if !keeping.source.refs(&write.token, &named).await?.is_empty() {
        return stop(format!(
            "{named} is no longer empty, so nothing was pushed. Keep into a new empty repository."
        ));
    }
    update!(Job::query().filter(Job::id.eq(keeping.job.id)) {
        kept_repository: Some(lower(&named)),
    })
    .await?;
    let uncommitted = keeping
        .bundled
        .as_ref()
        .map(|bundled| bundled.uncommitted)
        .unwrap_or_default();

    if keeping.source.is_simulated() {
        github::note_simulated_refs(&named, &keeping.refs).await?;
        log.say("simulated GitHub: not pushed").await?;
    } else {
        push_refs(keeping, &write, &named, log).await?;
    }
    log.say(format!("Kept in {url}: {}.", branches(&keeping.refs))).await?;
    log.say(format!("{uncommitted} uncommitted paths on the Box were left out."))
        .await?;

    Ok(())
}

async fn push_refs(
    keeping: &Keeping,
    write: &GrantedToken,
    named: &Repository,
    log: &mut JobLog,
) -> Result<(), Failure> {
    let scratch = keeping.scratch.as_ref().expect("the fetch phase ran");
    let url = repository_url(&lower(named));
    let git = Git::new(scratch.dir(), Phase::Push, &url);
    let repo = scratch.path("repo.git").to_string_lossy().into_owned();
    let git_dir = format!("--git-dir={repo}");
    let remote = format!("{}/{named}.git", github_web());
    let token = write.token.secret();
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
    log.redact([token, basic.as_str()]);

    let scheme = if remote.starts_with("http://") { "http" } else { "https" };
    let leases: Vec<String> = keeping
        .refs
        .iter()
        .map(|kept| format!("--force-with-lease={}:", kept.name))
        .collect();
    let refspecs: Vec<String> = keeping.refs.iter().map(|kept| format!("{0}:{0}", kept.name)).collect();
    let mut arguments = vec![git_dir.as_str(), "push", "--atomic", "--quiet"];
    arguments.extend(leases.iter().map(String::as_str));
    arguments.push(&remote);
    arguments.extend(refspecs.iter().map(String::as_str));
    let pushed = git
        .run(
            &arguments,
            &[
                (format!("protocol.{scheme}.allow"), "always".to_owned()),
                ("http.followRedirects".to_owned(), "false".to_owned()),
                (
                    format!("http.{remote}.extraHeader"),
                    format!("Authorization: Basic {basic}"),
                ),
            ],
            log,
        )
        .await?;
    if !pushed.ok() {
        return stop(format!(
            "GitHub did not take the push: see the log. Look at {url} before you keep again."
        ));
    }

    Ok(())
}

/// `git` as decision 25 runs it: `KITCHEN_GIT_BIN` under `prlimit`, with the phase's deadline,
/// the inherited environment cleared and every setting through `GIT_CONFIG_COUNT`, so the write
/// token is in no argument.
struct Git<'a> {
    bin: String,
    scratch: &'a Path,
    phase: Phase,
    /// The repository's page, for the sentences of the push phase; empty before it.
    url: &'a str,
}

/// What one `git` printed.
struct Ran {
    exit: Option<i32>,
    stdout: String,
}

impl Ran {
    fn ok(&self) -> bool {
        self.exit == Some(0)
    }
}

impl<'a> Git<'a> {
    fn new(scratch: &'a Path, phase: Phase, url: &'a str) -> Self {
        Self {
            bin: laravel::config().section::<Keep>().git_bin.clone(),
            scratch,
            phase,
            url,
        }
    }

    fn command(&self, arguments: &[&str], config: &[(String, String)]) -> Process {
        let mut command = vec![
            PRLIMIT.to_owned(),
            format!("--fsize={FILE_SIZE_LIMIT}"),
            format!("--as={ADDRESS_SPACE_LIMIT}"),
            "--".to_owned(),
            self.bin.clone(),
        ];
        command.extend(arguments.iter().map(|argument| (*argument).to_owned()));
        let settings: Vec<(String, String)> = [
            ("core.hooksPath".to_owned(), "/dev/null".to_owned()),
            ("protocol.allow".to_owned(), "never".to_owned()),
        ]
        .into_iter()
        .chain(config.iter().cloned())
        .collect();

        let mut process = Process::new(command)
            .without_inheriting_env()
            .env("HOME", self.scratch)
            .env("GIT_CONFIG_GLOBAL", self.scratch.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_COUNT", settings.len().to_string());
        if self.phase == Phase::Push {
            for name in PASSED_TO_PUSH {
                if let Some(value) = std::env::var_os(name) {
                    process = process.env(name, value);
                }
            }
        }
        for (at, (key, value)) in settings.into_iter().enumerate() {
            process = process
                .env(format!("GIT_CONFIG_KEY_{at}"), key)
                .env(format!("GIT_CONFIG_VALUE_{at}"), value);
        }

        process.timeout(self.phase.deadline())
    }

    async fn run(&self, arguments: &[&str], config: &[(String, String)], log: &mut JobLog) -> Result<Ran, Failure> {
        self.read(self.command(arguments, config), log).await
    }

    /// Runs `process` and keeps at most [`GIT_PRINTS`] of its stdout: past that, or past
    /// [`STDERR_KEPT`] of stderr, `git` is stopped and so is the job.
    async fn read(&self, process: Process, log: &mut JobLog) -> Result<Ran, Failure> {
        let mut stdout = Vec::new();
        match self
            .stream(process, log, |bytes| at_most(&mut stdout, bytes, GIT_PRINTS))
            .await?
        {
            Streamed::Exited(exit) => Ok(Ran {
                exit,
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
            }),
            Streamed::Stopped | Streamed::Flooded => stop(self.printed_too_much()),
        }
    }

    async fn stream(
        &self,
        process: Process,
        log: &mut JobLog,
        stdout: impl FnMut(&[u8]) -> ControlFlow<()>,
    ) -> Result<Streamed, Failure> {
        streamed(process, self.phase, self.url, log, stdout).await
    }

    fn printed_too_much(&self) -> String {
        let said = format!(
            "git printed more than the Kitchen reads in the {} phase",
            self.phase.name()
        );
        match self.phase {
            Phase::Push => format!(
                "{said}. GitHub may have taken the push: look at {} before you keep again.",
                self.url
            ),
            _ => format!("{said}, so nothing was pushed."),
        }
    }
}

/// How a streamed command ended.
enum Streamed {
    Exited(Option<i32>),
    /// The reader of its stdout stopped it.
    Stopped,
    /// It printed more than [`STDERR_KEPT`] on stderr and was stopped.
    Flooded,
}

/// Runs `process` without keeping its output: each stdout chunk goes to `stdout` as it arrives,
/// and at most [`STDERR_KEPT`] of stderr is kept for the log. A `Break` from `stdout`, or more
/// stderr than that, kills the process and its group. The Box and `git` print what a stranger's
/// work makes them print, so nothing they print is held whole in the Kitchen's memory.
async fn streamed(
    process: Process,
    phase: Phase,
    url: &str,
    log: &mut JobLog,
    mut stdout: impl FnMut(&[u8]) -> ControlFlow<()>,
) -> Result<Streamed, Failure> {
    let mut running = process.quietly().start()?;
    let mut chunks = running.chunks();
    let mut errors = Capped::default();
    let mut cut = None;
    while let Some(output) = chunks.next().await {
        let flow = match output.kind() {
            OutputKind::Stdout => stdout(output.bytes()),
            OutputKind::Stderr if errors.add(output.bytes()) => ControlFlow::Continue(()),
            OutputKind::Stderr => {
                cut = Some(Streamed::Flooded);
                break;
            }
        };
        if flow.is_break() {
            cut = Some(Streamed::Stopped);
            break;
        }
    }
    drop(chunks);
    if let Some(cut) = cut {
        drop(running);
        stderr(log, &errors.text()).await?;
        return Ok(cut);
    }
    let exit = match running.wait().await {
        Ok(result) => result.exit_code(),
        Err(error) if error.is::<ProcessTimedOut>() => return stop(phase.too_long(url)),
        Err(error) => return Err(error.into()),
    };
    stderr(log, &errors.text()).await?;

    Ok(Streamed::Exited(exit))
}

/// `bytes` onto `kept` while it stays within `most`, else `Break`.
fn at_most(kept: &mut Vec<u8>, bytes: &[u8], most: usize) -> ControlFlow<()> {
    if kept.len() + bytes.len() > most {
        return ControlFlow::Break(());
    }
    kept.extend_from_slice(bytes);

    ControlFlow::Continue(())
}

/// At most [`STDERR_KEPT`] bytes of a command's stderr.
#[derive(Default)]
struct Capped(Vec<u8>);

impl Capped {
    /// Whether all of `bytes` fit.
    fn add(&mut self, bytes: &[u8]) -> bool {
        let room = STDERR_KEPT.saturating_sub(self.0.len());
        self.0.extend_from_slice(&bytes[..bytes.len().min(room)]);

        bytes.len() <= room
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
}

/// A command's stderr into the log, each line through `redact::redact` and indented, so that no
/// line of the Box's or `git`'s opens a phase.
async fn stderr(log: &mut JobLog, text: &str) -> laravel::Result<()> {
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        log.output(Stream::Stderr, &format!("   {}\n", redact::redact(line)))
            .await?;
    }
    log.flush().await?;

    Ok(())
}

/// The branches of `refs`, by name, and how many tags.
fn branches(refs: &[GitRef]) -> String {
    let heads: Vec<String> = refs
        .iter()
        .filter_map(|kept| kept.name.strip_prefix("refs/heads/"))
        .map(redact::redact)
        .collect();
    let tags = refs.iter().filter(|kept| kept.name.starts_with("refs/tags/")).count();
    let mut said = match heads.len() {
        0 => "no branch".to_owned(),
        1 => format!("the branch {}", heads[0]),
        _ => format!("the branches {}", listed(&heads)),
    };
    if tags > 0 {
        said.push_str(&format!(" and {tags} tag{}", if tags == 1 { "" } else { "s" }));
    }

    said
}

/// Up to [`LISTED`] items, and how many more.
fn listed(items: &[String]) -> String {
    let mut said = items.iter().take(LISTED).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > LISTED {
        said.push_str(&format!(" and {} more", items.len() - LISTED));
    }

    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_stays_inside_link() {
        assert_eq!(KeepDirectory::parse("  ").unwrap(), None);
        assert_eq!(
            KeepDirectory::parse("work/app/").unwrap(),
            Some(KeepDirectory("work/app".to_owned()))
        );
        for bad in ["/etc", "../x", "a/../../b", "a\nb", "a\u{7}"] {
            assert_eq!(KeepDirectory::parse(bad), Err(Refused::Directory), "{bad:?}");
        }
        assert!(KeepDirectory::parse("a..b").unwrap().is_some());
    }

    #[test]
    fn the_box_says_what_it_bundled_in_lines_the_kitchen_reads_as_material() {
        let said = Said::of(&format!(
            "directory app\nlfs\nnoise\nkeep {} 2048 3 7\n",
            "a".repeat(64)
        ));
        assert!(said.lfs);
        assert_eq!(said.refs, 3);
        assert_eq!(
            said.bundled,
            Some(Bundled {
                directory: "app".to_owned(),
                sha256: "a".repeat(64),
                bytes: 2048,
                uncommitted: 7,
            })
        );
        assert_eq!(Said::of("keep nothex 1 1 1\n").bundled, None);
    }

    #[test]
    fn the_phases_fit_inside_an_attempt() {
        let all: u64 = [Phase::Check, Phase::Bundle, Phase::Fetch, Phase::Verify, Phase::Push]
            .iter()
            .map(|phase| phase.minutes())
            .sum();
        assert_eq!(all, 25);
        assert!(Duration::from_secs(all * 60) < KEEP_DEADLINE);
    }
}
