//! `sc`'s way into the Kitchen. A CLI sign-in is approved by its person in the browser and yields
//! a CLI token. The approval also takes the person's GitHub token out of their session and keeps
//! it as the token's grant.
//!
//! A grant is kept encrypted in the `database` cache store for at most an hour and never past
//! GitHub's own expiry, keyed by the hash of the sign-in's secret and then of the CLI token, so a
//! key is never reused by another sign-in or token.
//!
//! Launches and reads use the grant where it is and leave it, so one browser trip serves every
//! launch within its hour. Neither hands on the refresh token: a Box gets the Kitchen App's
//! installation token, not the person's (#296), and nothing in the Kitchen renews a person's
//! token. Before that a launch took the grant, because the Box got the refresh token and GitHub
//! accepts one once.

use laravel::auth::social::Token;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use laravel::{cache, crypt, db, str};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::actions::github::{self, GitHubSource, GitHubTokenNeeded, RateLimited};
use crate::actions::launch::{self, BoxName, Checked, FirstThread, Found, LaunchTarget, Refusal, TargetKind, Which};
use crate::actions::workstations::{self, LinkChoice};
use crate::actions::{github_grant, jobs, membership, sc};
use crate::config::box_token::BoxTokenMode;
use crate::models::{BoxRecord, CliSignIn, CliToken, Job, JobKind, LaunchResult, SignInState, User};

const STORE: &str = "database";

/// How long a person has to approve a sign-in.
const SIGN_IN_MINUTES: i64 = 10;

/// How long the CLI has, after the approval, to collect its token. It polls every two seconds.
const COLLECT_MINUTES: i64 = 2;

/// A token nobody used for this long is refused and deleted.
const UNUSED_DAYS: i64 = 30;

/// How often a token's use is written down, at most.
const NOTED_EVERY_SECONDS: i64 = 60;

/// Letters nobody reads as another letter or a digit.
const CODE_LETTERS: &str = "BCDFGHJKLMNPQRSTVWXZ";

pub struct Begun {
    pub sign_in: CliSignIn,
    /// The CLI polls with it. Only its hash is stored.
    pub secret: String,
}

/// Starts a CLI sign-in. With `renewing`, the approval renews that token instead of minting one.
pub async fn begin(name: &str, renewing: Option<&CliToken>) -> laravel::Result<Begun> {
    let now = Timestamp::from(laravel::now());
    let expired = CliSignIn::query().filter(CliSignIn::expires_at.lt(now)).get().await?;
    for sign_in in &expired {
        forget(&sign_in_key(sign_in)).await?;
    }
    if !expired.is_empty() {
        let ids: Vec<u64> = expired.iter().map(|sign_in| sign_in.id).collect();
        CliSignIn::query().filter(CliSignIn::id.is_in(ids)).delete().await?;
    }

    let secret = str::random(48);
    let mut tries = 0;
    loop {
        let created = create!(CliSignIn {
            user_code: user_code(),
            secret_hash: hash(&secret),
            name: name,
            cli_token_id: renewing.map(|token| token.id),
            expires_at: now + SIGN_IN_MINUTES.minutes(),
        })
        .await;
        match created {
            Ok(sign_in) => return Ok(Begun { sign_in, secret }),
            Err(error) if db::is_unique_violation(&error) && tries < 3 => tries += 1,
            Err(error) => return Err(error),
        }
    }
}

/// The sign-in whose code a person typed, in any case, with or without the dash.
pub async fn by_code(code: &str) -> laravel::Result<Option<CliSignIn>> {
    let Some(code) = normalized(code) else {
        return Ok(None);
    };

    CliSignIn::first_where(CliSignIn::user_code.eq(code)).await
}

/// A code as typed or as a link carries it, in any case and with or without the dash, written
/// as `BCDF-GHJK`; `None` when it is not eight of the code's letters.
pub fn normalized(code: &str) -> Option<String> {
    let letters: String = code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let possible = letters.len() == 8 && letters.chars().all(|c| CODE_LETTERS.contains(c));
    possible.then(|| format!("{}-{}", &letters[..4], &letters[4..]))
}

pub enum Approval {
    Approved,
    Expired,
    /// A renewal of a token that is not this person's.
    Foreign,
    /// GitHub does not say that the person is an active member of the organization. `reason`
    /// is sign-in's sentence. Nothing is revoked here: GitHub also refuses a person's own token
    /// for reasons that are no departure, and the guard's own question ends what they hold.
    NotMember {
        reason: String,
    },
    /// GitHub limits the rate of the person's token, so nobody knows whether they are a member.
    /// The sign-in is noted as stopped by it, and the next poll tells `sc`.
    RateLimited(RateLimited),
}

/// Approves a sign-in as `user` and hands it their GitHub token, which leaves the session. A
/// sign-in that is approved already stays as it is.
///
/// GitHub is asked first, with that token, whether the person is still a member: a browser's
/// session outlives a membership, and a CLI token must not be minted from one that did.
pub async fn approve(session: &Session, user: &User, sign_in: &CliSignIn) -> laravel::Result<Approval> {
    match sign_in.state() {
        SignInState::Expired => return Ok(Approval::Expired),
        SignInState::Approved(_) => return Ok(Approval::Approved),
        SignInState::Pending => {}
    }
    if let Some(renewed) = sign_in.cli_token_id {
        let renewed = CliToken::find(renewed).await?;
        if renewed.is_none_or(|token| token.user_id != user.id) {
            return Ok(Approval::Foreign);
        }
    }
    let token = github::token(session, user)?;
    let refusal = match membership::refusal(&user.login, &token).await {
        Ok(refusal) => refusal,
        Err(error) => {
            let Some(limited) = error.downcast_ref::<RateLimited>().copied() else {
                return Err(error);
            };
            cache::store(STORE)?
                .put(
                    &rate_limited_key(sign_in),
                    limited.reset.map(Timestamp::as_second),
                    SIGN_IN_MINUTES.minutes(),
                )
                .await?;
            return Ok(Approval::RateLimited(limited));
        }
    };
    if let Some(reason) = refusal {
        return Ok(Approval::NotMember { reason });
    }
    membership::confirmed(user).await;
    if BoxTokenMode::now() == BoxTokenMode::Launcher {
        github_grant::keep(user, &token).await?;
    }
    let grant = Grant::new(token);
    let seconds = grant.seconds_left();
    if seconds <= 0 {
        github::forget_token(session);
        return Err(GitHubTokenNeeded.into());
    }

    // The grant is in place before the approval, so a poll that sees the approval finds it.
    let key = sign_in_key(sign_in);
    if !cache::store(STORE)?
        .add(&key, crypt::encrypt(&grant)?, seconds.seconds())
        .await?
    {
        return Ok(Approval::Approved);
    }
    let now = Timestamp::from(laravel::now());
    let claimed = update!(CliSignIn::query().filter(CliSignIn::id.eq(sign_in.id) & CliSignIn::approved_at.is_null()) {
        user_id: user.id,
        approved_at: now,
        expires_at: now + COLLECT_MINUTES.minutes(),
    })
    .await?;
    if claimed == 0 {
        forget(&key).await?;
        return Ok(Approval::Approved);
    }
    github::forget_token(session);

    Ok(Approval::Approved)
}

pub enum Poll {
    Unknown,
    Pending,
    Expired,
    /// The approval ran into GitHub's rate limit. `sc` hears it once and stops waiting: the
    /// sign-in is withdrawn.
    RateLimited(RateLimited),
    /// `token` is the plaintext of a newly minted token; a renewal has none.
    Approved {
        login: String,
        token: Option<String>,
    },
}

/// What the CLI learns when it polls with its secret. An approved sign-in is collected once: its
/// row is deleted and its grant moves to the token.
pub async fn poll(secret: &str) -> laravel::Result<Poll> {
    let Some(sign_in) = CliSignIn::first_where(CliSignIn::secret_hash.eq(hash(secret))).await? else {
        return Ok(Poll::Unknown);
    };
    let user_id = match sign_in.state() {
        SignInState::Pending => {
            let key = rate_limited_key(&sign_in);
            let Some(reset) = cache::store(STORE)?.get::<Option<i64>>(&key).await? else {
                return Ok(Poll::Pending);
            };
            withdraw(&sign_in).await?;
            forget(&key).await?;
            return Ok(Poll::RateLimited(RateLimited {
                reset: reset.and_then(|at| Timestamp::from_second(at).ok()),
            }));
        }
        SignInState::Expired => {
            forget(&sign_in_key(&sign_in)).await?;
            return Ok(Poll::Expired);
        }
        SignInState::Approved(user_id) => user_id,
    };

    // The delete is the claim: of two polls at once, one collects the token.
    let deleted = CliSignIn::query().filter(CliSignIn::id.eq(sign_in.id)).delete().await?;
    if deleted == 0 {
        return Ok(Poll::Unknown);
    }
    let Some(user) = User::find(user_id).await? else {
        return Ok(Poll::Unknown);
    };

    let (token, plaintext) = match sign_in.cli_token_id {
        Some(renewed) => match CliToken::find(renewed).await? {
            Some(token) => (token, None),
            None => return Ok(Poll::Unknown),
        },
        None => {
            let plaintext = str::random(48);
            let token = create!(CliToken {
                user_id: user.id,
                name: &sign_in.name,
                token_hash: hash(&plaintext),
                created_at: laravel::now(),
            })
            .await?;
            (token, Some(plaintext))
        }
    };
    if let Some(grant) = take(&sign_in_key(&sign_in)).await? {
        keep(&token_key(&token), &grant).await?;
        forget_if_revoked(&token).await?;
    }

    Ok(Poll::Approved {
        login: user.login,
        token: plaintext,
    })
}

/// The CLI token in the request's `Authorization: Bearer` header, if it is one. A token unused
/// for `UNUSED_DAYS` is revoked when it is found, and its person's GitHub grant goes with it.
pub async fn presented(request: &Request) -> laravel::Result<Option<CliToken>> {
    let Some(bearer) = request.bearer_token() else {
        return Ok(None);
    };
    let Some(token) = CliToken::first_where(CliToken::token_hash.eq(hash(bearer))).await? else {
        return Ok(None);
    };

    let used = token.last_used_at.unwrap_or(token.created_at);
    if used + (UNUSED_DAYS * 24).hours() <= Timestamp::from(laravel::now()) {
        revoke(&token).await?;
        github_grant::forget(token.user_id).await?;
        return Ok(None);
    }

    Ok(Some(token))
}

/// Notes that the token was used, at most once in `NOTED_EVERY_SECONDS`. `sc` follows a job with
/// a request every second or two, and a write on each of them made every such read wait for
/// SQLite's one write lock, and fail when the queue worker kept it. The note only feeds the
/// `UNUSED_DAYS` of `presented`, so one that cannot be written is logged and the request goes on.
pub async fn used(mut token: CliToken) {
    let now = Timestamp::from(laravel::now());
    if token
        .last_used_at
        .is_some_and(|noted| now < noted + NOTED_EVERY_SECONDS.seconds())
    {
        return;
    }

    let noted = update!(token {
        last_used_at: laravel::now(),
    })
    .await;
    if let Err(error) = noted {
        tracing::warn!(token = token.id, %error, "a CLI token's last use was not noted");
    }
}

/// The GitHub token `sc`'s reads ask GitHub with: the grant's, read and left where it is, or the
/// access-only copy a launch left. Neither comes with a refresh token. Without one of them, or
/// for a person the CLI token is not of, it fails with [`GitHubTokenNeeded`].
pub async fn github_token(token: &CliToken, user: &User) -> laravel::Result<Token> {
    if token.user_id != user.id {
        return Err(GitHubTokenNeeded.into());
    }
    let grant = read(&token_key(token)).await?.ok_or(GitHubTokenNeeded)?;

    Ok(grant.for_reads().token)
}

/// Ends a token, its grant, its access-only copy and a renewal of it that is under way, with the
/// renewal's grant.
///
/// The row goes first and the grants after it. Whoever stores a grant for a token looks for the
/// row afterwards ([`forget_if_revoked`]), so one of the two always removes what was stored.
pub async fn revoke(token: &CliToken) -> laravel::Result<()> {
    let renewals = CliSignIn::query()
        .filter(CliSignIn::cli_token_id.eq(token.id))
        .get()
        .await?;
    CliToken::query().filter(CliToken::id.eq(token.id)).delete().await?;
    for renewal in &renewals {
        forget(&sign_in_key(renewal)).await?;
    }
    forget_grants(token).await
}

/// Ends a sign-in nobody may collect any more, with its grant. The row goes first, as in
/// [`revoke`]: an approval that stored a grant and then finds no row to claim forgets it.
pub async fn withdraw(sign_in: &CliSignIn) -> laravel::Result<()> {
    CliSignIn::query().filter(CliSignIn::id.eq(sign_in.id)).delete().await?;

    forget(&sign_in_key(sign_in)).await
}

/// Removes what was just stored for a token that was revoked meanwhile. Call it after the write:
/// [`revoke`] deletes the row before it forgets, so a write it did not see is seen gone here.
/// The row is found by its hash, as the grants are: SQLite may give a later token the same id.
async fn forget_if_revoked(token: &CliToken) -> laravel::Result<()> {
    if CliToken::first_where(CliToken::token_hash.eq(token.token_hash.as_str()))
        .await?
        .is_some()
    {
        return Ok(());
    }

    forget_grants(token).await
}

async fn forget_grants(token: &CliToken) -> laravel::Result<()> {
    forget(&token_key(token)).await?;
    // The access-only copy a launch left before launches kept the grant; it lasts an hour at
    // most, so this line can go once no Kitchen from before runs.
    forget(&read_key(token)).await
}

/// What a launch from the CLI came to.
pub enum CliLaunch {
    /// The Box, ready (`job` `None`; nothing was asked of GitHub) or launching.
    Box {
        name: BoxName,
        target: LaunchTarget,
        job: Option<u64>,
        found: Found,
        /// Whether this request started the job.
        started: bool,
    },
    /// The Box has an unfinished delete job.
    BeingDeleted {
        name: BoxName,
    },
    /// The Box has an unfinished stop job.
    BeingStopped {
        name: BoxName,
    },
    /// The Box has an unfinished Keep job (ADR-0008, decision 24).
    BeingKept {
        name: BoxName,
    },
    /// The name is the bake Machine of a Repository image, and a bake runs on it.
    BeingBaked {
        name: BoxName,
    },
    /// A launch with a first thread found the Box ready or launching already. That Box keeps
    /// the threads it has, so nothing was started.
    KeepsItsThreads {
        name: BoxName,
    },
    /// The token has no grant, or GitHub no longer accepts it: the person signs in again.
    NeedsGitHub,
    Refused(Refusal),
}

/// Launches the Box `which` names for `target` with the token's grant, unless that Box is ready
/// or under way already. The grant stays for the next launch, and the launch writes nothing to
/// the store, so a sign-out or a renewal beside it needs no care. Two launches of one Box at once
/// are told apart by the job's claim (`jobs::start`), not by the grant.
pub async fn launch(
    user: &User,
    source: GitHubSource<'_>,
    target: LaunchTarget,
    thread: Option<FirstThread>,
    which: &Which,
    link: Option<LinkChoice>,
) -> laravel::Result<CliLaunch> {
    if let Some(launched) = launched(user, &target, which).await? {
        if let (Some(choice), CliLaunch::Box { name, .. }) = (link, &launched) {
            keep_choice(user, name, choice).await?;
        }
        return Ok(keeping_threads(launched, thread.is_some()));
    }
    let github = match source.token(user).await {
        Ok(token) => token,
        Err(error) if error.is::<GitHubTokenNeeded>() => return Ok(CliLaunch::NeedsGitHub),
        Err(error) => return Err(error),
    };

    let checked = match check(&github, user, target, which).await {
        Ok(Ok(checked)) => checked,
        Ok(Err(refusal)) => return Ok(CliLaunch::Refused(refusal)),
        Err(error) if error.is::<GitHubTokenNeeded>() => {
            if let GitHubSource::Cli(token) = source {
                forget_refused(token, &github).await?;
            }
            return Ok(CliLaunch::NeedsGitHub);
        }
        Err(error) => return Err(error),
    };

    let with_thread = thread.is_some();
    Ok(
        match launch::start(user, &github, &checked, thread, link, false).await? {
            Err(refusal) => CliLaunch::Refused(refusal),
            Ok(started) => {
                let launched = under_way(
                    &started.job,
                    started.job.machine.parse()?,
                    checked.target,
                    started.found,
                    started.started,
                );
                if started.started {
                    launched
                } else {
                    keeping_threads(launched, with_thread)
                }
            }
        },
    )
}

/// A Box that is ready or launching already takes a Link to the caller gave without a Launch:
/// the choice is the Box's, not the Launch's.
async fn keep_choice(user: &User, name: &BoxName, choice: LinkChoice) -> laravel::Result<()> {
    if !workstations::may_choose(user.id, choice).await? {
        return Err(laravel::abort_with(422, workstations::NOT_YOURS));
    }
    if let Some(record) = BoxRecord::first_where(BoxRecord::machine.eq(name.as_str())).await?
        && record.user_id == user.id
        && record.link_to() != choice
    {
        workstations::choose(&record, choice).await?;
    }

    Ok(())
}

/// A Box that is ready or launching already would not get the launcher's first thread. The Box a
/// retried request made got it from the first try.
pub(crate) fn keeping_threads(launched: CliLaunch, with_thread: bool) -> CliLaunch {
    match launched {
        CliLaunch::Box { name, found, .. } if with_thread && found != Found::ByRequest => {
            CliLaunch::KeepsItsThreads { name }
        }
        launched => launched,
    }
}

/// Drops a grant GitHub refused, so it is not tried again, unless a renewal replaced it meanwhile.
async fn forget_refused(token: &CliToken, refused: &Token) -> laravel::Result<()> {
    let key = token_key(token);
    if read(&key)
        .await?
        .is_some_and(|stored| stored.token.access == refused.access)
    {
        forget(&key).await?;
    }

    Ok(())
}

pub(crate) fn under_way(job: &Job, name: BoxName, target: LaunchTarget, found: Found, started: bool) -> CliLaunch {
    match job.kind {
        JobKind::Launch => CliLaunch::Box {
            name,
            target,
            job: Some(job.id),
            found,
            started,
        },
        JobKind::Delete => CliLaunch::BeingDeleted { name },
        JobKind::Stop => CliLaunch::BeingStopped { name },
        JobKind::Keep => CliLaunch::BeingKept { name },
        JobKind::Bake | JobKind::Rebuild | JobKind::Build => CliLaunch::BeingBaked { name },
    }
}

/// `#n` may be an issue or a pull request: the CLI cannot tell, so the pull request is checked
/// as the issue's page would lead to it.
pub(crate) async fn check(
    token: &Token,
    user: &User,
    target: LaunchTarget,
    which: &Which,
) -> laravel::Result<Result<Checked, Refusal>> {
    match launch::check(token, user, target, which).await? {
        Err(Refusal::IsPullRequest(pull)) => launch::check(token, user, pull, which).await,
        checked => Ok(checked),
    }
}

/// The person's own Box that `which` names for the target, when it has an unfinished job or its
/// last launch went well and its Machine is there. A request for another Box without a key has
/// none: it is a new Box.
pub(crate) async fn launched(user: &User, target: &LaunchTarget, which: &Which) -> laravel::Result<Option<CliLaunch>> {
    let mut candidates = vec![target.clone()];
    if let TargetKind::Issue(number) = target.kind {
        candidates.push(LaunchTarget {
            repository: target.repository.clone(),
            kind: TargetKind::PullRequest(number),
        });
    }

    let (records, found) = match which {
        Which::First => {
            let mut records = Vec::new();
            for candidate in &candidates {
                if let Ok(name) = launch::box_name(&user.login, candidate) {
                    records.extend(BoxRecord::of(user, &name).await?);
                }
            }
            (records, Found::Existing)
        }
        Which::Named(name) => (BoxRecord::of(user, name).await?.into_iter().collect(), Found::Existing),
        Which::Another(Some(key)) => (
            BoxRecord::by_request(user, key).await?.into_iter().collect(),
            Found::ByRequest,
        ),
        Which::Another(None) => return Ok(None),
    };

    let mut done = Vec::new();
    for record in records {
        let mut fits = candidates
            .iter()
            .map(|candidate| record.is_for(&candidate.clone().into()));
        if !fits.try_fold(false, |any, fits| fits.map(|fits| any || fits))? {
            continue;
        }
        // A record that fits a candidate is a repository's.
        let (name, Some(target)) = (record.name()?, record.target()?.launch_target().cloned()) else {
            continue;
        };
        if let Some(job) = jobs::unfinished(name.as_str()).await? {
            return Ok(Some(under_way(&job, name, target, found, false)));
        }
        if record.last_launch == Some(LaunchResult::Done) {
            done.push((name, target));
        }
    }
    if done.is_empty() {
        return Ok(None);
    }

    let machines = sc::machines().await?;
    let ready = done
        .into_iter()
        .find(|(name, _)| machines.iter().any(|machine| machine.name == name.as_str()));

    Ok(ready.map(|(name, target)| CliLaunch::Box {
        name,
        target,
        job: None,
        found,
        started: false,
    }))
}

#[derive(Serialize, Deserialize)]
struct Grant {
    token: Token,
    until: Timestamp,
}

impl Grant {
    fn new(token: Token) -> Self {
        let mut until = Timestamp::from(laravel::now()) + 1.hour();
        if let Some(expires_at) = token.expires_at {
            until = until.min(expires_at - 1.minute());
        }

        Self { token, until }
    }

    /// The grant as a read or a launch may use it: the access token until the same end, and no
    /// refresh token, so it renews nothing.
    fn for_reads(&self) -> Self {
        let mut token = self.token.clone();
        token.refresh = None;

        Self {
            token,
            until: self.until,
        }
    }

    fn seconds_left(&self) -> i64 {
        self.until.as_second() - Timestamp::from(laravel::now()).as_second()
    }
}

/// Keeps a grant until its own end, so moving it keeps the time it has left.
async fn keep(key: &str, grant: &Grant) -> laravel::Result<()> {
    let seconds = grant.seconds_left();
    if seconds <= 0 {
        return forget(key).await;
    }

    cache::store(STORE)?
        .put(key, crypt::encrypt(grant)?, seconds.seconds())
        .await
}

/// Takes a grant out of the store. `forget` says whether it removed the entry, so of two takers
/// at once only one gets the grant.
async fn take(key: &str) -> laravel::Result<Option<Grant>> {
    let store = cache::store(STORE)?;
    let Some(encrypted) = store.get::<String>(key).await? else {
        return Ok(None);
    };
    if !store.forget(key).await? {
        return Ok(None);
    }
    let grant: Option<Grant> = crypt::decrypt(&encrypted).ok();

    Ok(grant.filter(|grant| grant.seconds_left() > 0))
}

/// Reads a grant and leaves it in the store.
async fn read(key: &str) -> laravel::Result<Option<Grant>> {
    let Some(encrypted) = cache::store(STORE)?.get::<String>(key).await? else {
        return Ok(None);
    };
    let grant: Option<Grant> = crypt::decrypt(&encrypted).ok();

    Ok(grant.filter(|grant| grant.seconds_left() > 0))
}

async fn forget(key: &str) -> laravel::Result<()> {
    cache::store(STORE)?.forget(key).await?;

    Ok(())
}

fn sign_in_key(sign_in: &CliSignIn) -> String {
    format!("cli-grant:sign-in:{}", sign_in.secret_hash)
}

fn rate_limited_key(sign_in: &CliSignIn) -> String {
    format!("cli-sign-in:rate-limited:{}", sign_in.secret_hash)
}

fn token_key(token: &CliToken) -> String {
    format!("cli-grant:token:{}", token.token_hash)
}

fn read_key(token: &CliToken) -> String {
    format!("cli-grant:read:{}", token.token_hash)
}

pub(crate) fn hash(secret: &str) -> String {
    Sha256::digest(secret)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Eight letters as `BCDF-GHJK`. `str::random` draws letters and digits evenly, so the upper case
/// of the letters it draws is even over `CODE_LETTERS`.
pub(crate) fn user_code() -> String {
    let mut letters = String::new();
    while letters.len() < 8 {
        let missing = 8 - letters.len();
        letters.extend(
            str::random(32)
                .chars()
                .map(|c| c.to_ascii_uppercase())
                .filter(|c| CODE_LETTERS.contains(*c))
                .take(missing),
        );
    }

    format!("{}-{}", &letters[..4], &letters[4..])
}
