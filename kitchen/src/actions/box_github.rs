//! A Box's GitHub token (#296). A Box holds the Kitchen's installation token for its one
//! repository, never a person's. It renews that token at `POST /api/github-token` with a secret
//! the Kitchen made for it at its Launch. The secret is worth nothing at GitHub. The Kitchen keeps
//! its hash on the Box's record, and the secret itself, encrypted, only while the Box has not
//! proved that it holds it. The secret names that record, so it yields a token for that Box's
//! repository and no other.
//!
//! What ends a secret, and nothing else does: the next one taking its place, the Box's deletion,
//! and a Launch that finds the repository under another id at GitHub. [`handover`] has the
//! states. The next one takes its place at the Box's first renewal with it, which is proof that
//! the Box holds it, or when a Launch's log reaches phase 4, which is the Box's signal that it
//! wrote its secrets and no proof ([`handover`] says what a forged signal does).
//!
//! A secret is pending when the last Launch that sent the Box its secrets did not reach phase 4,
//! and no renewal has arrived with that secret since. With none pending, one successful Launch
//! ends the secret before it. While one is pending, the Box may hold it already, so a Launch
//! sends that same one again, and it takes two successful Launches to end a secret that was
//! copied: the first makes the pending secret the Box's only one, the second replaces it.
//!
//! The pending secret is kept encrypted until it is promoted, the Box is deleted, or a Launch
//! finds the repository under another id. A Launch that gives up for good does not clear it:
//! the Box may have written it before the Launch failed, and without it the next Launch would
//! have to send another one, a third beside two.
//!
//! The record's secrets change in three statements, and each is safe beside the others.
//! [`proved`] is one `UPDATE` that reads nothing first. [`offer_as_read`] writes only while the
//! record holds the whole state it decided from. [`renew`] promotes first and reads after.
//!
//! The Box's record keeps GitHub's id of the repository, not only its name. At every renewal the
//! Kitchen asks GitHub again: is the launcher still a member of the organization, and what may
//! they do on the repository now. Nothing a Launch found about the launcher's access is kept.
//!
//! In `launcher` mode (#409) a Box its launcher alone can reach holds its launcher's own GitHub
//! user token instead ([`BoxGitHubToken::Launcher`]), and a renewal hands the current token of
//! the launcher's grant (`actions::github_grant`). The renewal secret and its states are the same.

use std::fmt;
use std::net::IpAddr;

use laravel::auth::social::Token;
use laravel::db::Condition;
use laravel::model::update;
use laravel::str;
use laravel::time::Timestamp;

use crate::actions::github::{self, Repository, ResolvedRepository, SameName};
use crate::actions::github_app::{
    self, AppUnavailable, BoxAccess, BoxReach, BoxRepository, BoxToken, BoxTokenRefused, RenewedRefused, SiblingsNow,
};
use crate::actions::github_grant::{self, GrantRefused, GrantToken};
use crate::actions::launch::{BoxSecrets, Packages, Siblings};
use crate::actions::membership::{self, Standing};
use crate::config::box_token::BoxTokenMode;
use crate::models::{BoxRecord, PendingSecret, StoredSiblings, User};

pub mod grants;
pub mod handover;

pub use self::handover::SecretHash;
use self::handover::{Handover, Matched, Sends};

/// How a renewal secret starts, so a page or a summary that shows one redacts it by its shape.
pub const SECRET_PREFIX: &str = "kitchen_box_";

/// The secret a Box renews its GitHub token with. Shown once, to the Box.
pub struct RenewalSecret(String);

impl RenewalSecret {
    pub fn hash(&self) -> SecretHash {
        SecretHash::of(&self.0)
    }

    fn generate() -> Self {
        Self(format!("{SECRET_PREFIX}{}", str::random(40)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RenewalSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RenewalSecret([redacted])")
    }
}

/// Where a Box renews its GitHub token: the Kitchen's own address, from `APP_URL`.
pub fn renewal_url() -> String {
    format!("{}/api/github-token", laravel::config().app.url.trim_end_matches('/'))
}

/// What a Launch hands a Box for GitHub, and GitHub's one answer it follows: which repository
/// the name means now. The repository's secrets follow the same answer
/// (`repository_secrets::for_launch`), so a Box never gets one repository's token and another's
/// values.
#[derive(Debug)]
pub struct ForBox {
    pub token: BoxGitHubToken,
    pub access: BoxAccess,
    pub repository: ResolvedRepository,
    /// `Some` when the Box's token cannot push to its repository (#407).
    pub read_only: Option<ReadOnlyBox>,
}

/// A Box whose token cannot push to its repository: why, and where a change goes instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOnlyBox {
    pub why: ReadOnly,
    pub outlet: Outlet,
    /// `launcher` mode: where the person installs the Kitchen's App, when it is missing on the
    /// repository's owner ([`ReadOnly::AppNotInstalled`]) or on the launcher's own account, which
    /// leaves only a patch. Installed there, the next Launch's Box pushes (#407).
    pub install_url: Option<String>,
}

/// Why a Box's token can read its repository and cannot push to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnly {
    /// The launcher can only read the repository.
    LauncherReads,
    /// `launcher` mode: the launcher may write, but their GitHub App user token writes only where
    /// the Kitchen's App is installed, and it is not installed for the repository.
    AppNotInstalled,
}

/// Where a read-only Box gets a change out (#458). The Kitchen creates no fork and opens no pull
/// request: a fork needs the App permission `administration: write`, which would reach every
/// launcher-mode Box's token, and a pull request on the repository needs a write the token lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outlet {
    /// `launcher` mode: the launcher's own fork of the repository, which the Kitchen's App is
    /// installed for, so the launcher's token pushes there. The person opens the pull request.
    Fork(Repository),
    /// `launcher` mode: the App is installed on the launcher's account, which has no fork of the
    /// repository. Once the person forks it, the next Launch finds the fork.
    ForkFirst,
    /// A patch or bundle that the person applies where they can push.
    Patch,
}

impl ReadOnlyBox {
    /// The Launch's log line about it, which names the outlet.
    pub fn line(&self, login: &str, repository: &Repository) -> String {
        let why = match self.why {
            ReadOnly::LauncherReads => format!("{login} can read {repository} but not push to it"),
            ReadOnly::AppNotInstalled => format!(
                "{login}'s token can read {repository} but not push to it, because the Kitchen's GitHub App is not \
                 installed for it"
            ),
        };

        let outlet = match &self.outlet {
            Outlet::Fork(fork) => format!(
                "Its agent is told to push a change to the fork {fork} and to give the person the link that opens \
                 the pull request."
            ),
            Outlet::ForkFirst => format!(
                "{login} has no fork of {repository}: its agent is told to ask the person to fork it on GitHub and to \
                 hand over a patch until a Launch finds the fork."
            ),
            Outlet::Patch => "Its agent is told to hand over a change as a patch.".to_owned(),
        };

        format!("github: {why}: the Box is read-only. {outlet}")
    }
}

/// The GitHub token a Box holds.
#[derive(Debug)]
pub enum BoxGitHubToken {
    /// The Kitchen's App token for the Box's repository, at the launcher's access (#296).
    Installation(BoxToken),
    /// The launcher's own GitHub user token, from their grant (`launcher` mode, #409).
    Launcher(GrantToken),
}

impl BoxGitHubToken {
    pub fn secret(&self) -> &str {
        match self {
            Self::Installation(token) => token.token.secret(),
            Self::Launcher(token) => token.secret(),
        }
    }

    /// When the Box is told the token ends.
    pub fn expires_at(&self) -> Timestamp {
        match self {
            Self::Installation(token) => token.expires_at,
            Self::Launcher(token) => token.expires_at,
        }
    }

    /// What the App's token found for the sibling repositories. A launcher's own token asked
    /// about none: it reaches what the launcher reaches.
    pub fn siblings(&self) -> Option<&SiblingsNow> {
        match self {
            Self::Installation(token) => Some(token.siblings()),
            Self::Launcher(_) => None,
        }
    }
}

/// Why a Launch gets no token for its Box.
#[derive(Debug, thiserror::Error)]
pub enum LaunchRefused {
    #[error("{login} cannot read {repository} on GitHub now, so the Kitchen launches no Box for it.")]
    CannotRead { login: String, repository: Repository },
    #[error(transparent)]
    Token(#[from] BoxTokenRefused),
    /// `launcher` mode: the Kitchen holds no GitHub grant of the launcher's, or GitHub ended it.
    #[error(
        "The Kitchen holds no GitHub sign-in of {0} that it can hand a Box, so the Box cannot act as {0} on GitHub. Sign in to the Kitchen again, then launch again."
    )]
    NoGrant(String),
}

/// At a Launch: what the launcher may do on the repository, asked now with their token, and the
/// Box's token. With `BoxTokenMode::App` that is the App's token at that access, for that
/// repository alone, and a launcher who can only read gets a token that can only read. With
/// `BoxTokenMode::Launcher` it is the launcher's own token from their grant; the answer still
/// decides whether there is a Box and which repository's secrets it gets.
pub async fn for_launch(
    launcher: &User,
    token: &Token,
    repository: &Repository,
    hands: BoxTokenMode,
) -> laravel::Result<Result<ForBox, LaunchRefused>> {
    let found = github::resolve(token, repository).await?;
    let Some((resolved, access)) = found.and_then(|(resolved, access)| Some((resolved, BoxAccess::of(access)?))) else {
        return Ok(Err(LaunchRefused::CannotRead {
            login: launcher.login.clone(),
            repository: repository.clone(),
        }));
    };

    // The installation is found by the owner of the name the Launch was checked under. GitHub
    // follows an old name to where the repository is now, which may be another organization.
    let for_box = BoxRepository {
        id: resolved.id(),
        name: repository,
    };

    let box_token = match hands {
        BoxTokenMode::App => {
            match github_app::box_token(for_box, access, SiblingsNow::default(), Packages::Default).await? {
                Ok(token) => BoxGitHubToken::Installation(token),
                Err(refused) => return Ok(Err(LaunchRefused::Token(refused))),
            }
        }
        BoxTokenMode::Launcher => match github_grant::current(launcher).await? {
            Ok(token) => BoxGitHubToken::Launcher(token),
            Err(GrantRefused::Gone) => return Ok(Err(LaunchRefused::NoGrant(launcher.login.clone()))),
            Err(GrantRefused::GitHubFailed) => {
                return Err(laravel::Error::msg(format!(
                    "GitHub did not renew the GitHub token of {}",
                    launcher.login
                )));
            }
        },
    };

    let why = match (access, &box_token) {
        (BoxAccess::Read, _) => Some(ReadOnly::LauncherReads),
        (BoxAccess::Write, BoxGitHubToken::Installation(_)) => None,
        (BoxAccess::Write, BoxGitHubToken::Launcher(_)) if app_installed(token, repository).await => None,
        (BoxAccess::Write, BoxGitHubToken::Launcher(_)) => Some(ReadOnly::AppNotInstalled),
    };
    let read_only = match why {
        None => None,
        Some(why) => {
            let (outlet, launcher_lacks_app) = match box_token {
                BoxGitHubToken::Launcher(_) => outlet(launcher, token, resolved.repository()).await,
                // An installation token reaches one owner's repositories, never the launcher's own.
                BoxGitHubToken::Installation(_) => (Outlet::Patch, false),
            };
            let install_url = if why == ReadOnly::AppNotInstalled || launcher_lacks_app {
                github_app::install_link().await?
            } else {
                None
            };
            Some(ReadOnlyBox {
                why,
                outlet,
                install_url,
            })
        }
    };

    Ok(Ok(ForBox {
        token: box_token,
        access,
        repository: resolved,
        read_only,
    }))
}

/// Whether the Kitchen's App is installed for the repository, so that a launcher's own token can
/// push to it. A lookup that fails is logged and counts as installed: a Box is never called
/// read-only on a guess.
async fn app_installed(launcher_token: &Token, repository: &Repository) -> bool {
    installed(launcher_token, repository).await.unwrap_or_else(|error| {
        tracing::warn!(%repository, %error, "the Kitchen could not tell whether its GitHub App is installed for a Box");
        true
    })
}

async fn installed(launcher_token: &Token, repository: &Repository) -> laravel::Result<bool> {
    match github::simulated_app_installed(launcher_token, repository)? {
        Some(installed) => Ok(installed),
        None => github_app::installed_on(repository).await,
    }
}

/// Where a launcher-mode read-only Box gets a change out, and whether it is a patch because the
/// App is not installed for the launcher's own account. A `ghu_` token pushes only where the App
/// is installed, so a fork counts only where the App's installation covers it. Only the
/// repository of the upstream's name in the launcher's own account is looked at. A lookup that
/// fails is logged and the outlet is a patch: it never fails the Launch.
async fn outlet(launcher: &User, launcher_token: &Token, upstream: &Repository) -> (Outlet, bool) {
    let found = async {
        let asked: Repository = format!("{}/{}", launcher.login, upstream.name()).parse()?;
        let same_name = github::same_name(launcher_token, &launcher.login, upstream).await?;
        Ok::<_, laravel::Error>(match same_name {
            SameName::Fork(fork) if installed(launcher_token, &fork).await? => (Outlet::Fork(fork), false),
            SameName::Nothing if installed(launcher_token, &asked).await? => (Outlet::ForkFirst, false),
            SameName::Fork(_) | SameName::Nothing => (Outlet::Patch, true),
            SameName::Other => (Outlet::Patch, false),
        })
    };

    found.await.unwrap_or_else(|error| {
        tracing::warn!(%upstream, login = %launcher.login, %error, "the Kitchen could not look up a launcher's fork for a read-only Box");
        (Outlet::Patch, false)
    })
}

impl ForBox {
    /// The lines `box.sh secrets` reads, but for the renewal secret, which [`ForBox::offer`]
    /// gives: the token, where to renew, and the launcher's name and address for git, which an
    /// installation token cannot ask GitHub for. Commits on the Box stay the launcher's; pushes
    /// are the App's, or the launcher's with their own token. Never a refresh token. A read-only
    /// Box also gets `GH_PUSH=0`, `GH_FORK=<owner/name>` or `GH_FORK_FIRST=1` by its outlet, and
    /// `GH_APP_INSTALL_URL` where installing the App would let it push; a
    /// Box that can push gets none of these lines.
    pub fn hand_over(&self, launcher: &User, secrets: &mut BoxSecrets) {
        secrets.set("GH_TOKEN", self.token.secret());
        if let Some(read_only) = &self.read_only {
            secrets.tell("GH_PUSH", "0");
            match &read_only.outlet {
                Outlet::Fork(fork) => secrets.tell("GH_FORK", fork.to_string()),
                Outlet::ForkFirst => secrets.tell("GH_FORK_FIRST", "1"),
                Outlet::Patch => {}
            }
            if let Some(url) = &read_only.install_url {
                secrets.tell("GH_APP_INSTALL_URL", url);
            }
        }
        secrets.tell("GH_RENEWAL_URL", renewal_url());
        secrets.tell("GH_TOKEN_EXPIRES_AT", self.token.expires_at().as_second().to_string());
        let name = launcher
            .name
            .as_deref()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(&launcher.login);
        secrets.tell("GH_GIT_NAME", name);
        secrets.tell(
            "GH_GIT_EMAIL",
            format!(
                "{}+{}@users.noreply.{}",
                launcher.github_id,
                launcher.login,
                github::enterprise_host().unwrap_or_else(|| "github.com".to_owned())
            ),
        );
    }

    /// In the place of the token of [`for_launch`], which then reaches nobody: one more token for
    /// the same repository at the same access, that also reaches the sibling repositories of
    /// `asked` where the launcher has at least that access, and asks for container packages as
    /// `packages` says. Each sibling is asked about now with the launcher's token. The Box's own
    /// repository is not asked about again: it stays GitHub's one answer of this Launch. The
    /// launcher's own token reaches what the launcher reaches already, and stays as it is.
    pub async fn reaching(
        self,
        token: &Token,
        repository: &Repository,
        asked: &Siblings,
        packages: Packages,
    ) -> laravel::Result<Result<Self, LaunchRefused>> {
        if let BoxGitHubToken::Launcher(_) = self.token {
            return Ok(Ok(self));
        }
        let own = BoxRepository {
            id: self.repository.id(),
            name: repository,
        };
        let siblings = if asked.is_empty() {
            SiblingsNow::default()
        } else {
            github_app::siblings_at_launch(token, own, self.access, asked).await?
        };

        Ok(github_app::box_token(own, self.access, siblings, packages)
            .await?
            .map(|token| Self {
                token: BoxGitHubToken::Installation(token),
                ..self
            })
            .map_err(LaunchRefused::Token))
    }

    /// Puts this token where [`Self::hand_over`] put the one it replaces.
    pub fn hand_over_instead(&self, secrets: &mut BoxSecrets) {
        secrets.set_instead("GH_TOKEN", self.token.secret());
        secrets.tell_instead("GH_TOKEN_EXPIRES_AT", self.token.expires_at().as_second().to_string());
    }

    /// [`offer`], for the repository this Launch found at GitHub.
    pub async fn offer(&self, record: &BoxRecord) -> laravel::Result<RenewalSecret> {
        offer(record, self.repository.id()).await
    }
}

/// Whether a Box of this record ever held a renewal secret, proved or pending: then a Launch
/// reached its phase 3, and the secret may have been read by everyone who could reach the Box.
pub fn held_a_secret(record: &BoxRecord) -> bool {
    record.github_renewal_hash.is_some() || record.github_renewal_next_hash.is_some()
}

/// Notes on the Box's record that a Launch hands the Box its launcher's own GitHub token. Once
/// set it stays: the Box is its launcher's alone (`BoxRecord::audience`), and a renewal hands
/// the launcher's token for as long as the Kitchen runs in `launcher` mode.
pub async fn note_launcher_token(record: &BoxRecord) -> laravel::Result<()> {
    if record.launcher_token {
        return Ok(());
    }
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        launcher_token: true
    })
    .await?;

    Ok(())
}

/// Notes on the Box's record which sibling repositories this Launch asks the Box's token to
/// reach, before the Launch mints or says anything about them. It notes what
/// was asked and grants nothing: every mint asks GitHub what the launcher may do.
///
/// A record that asked once keeps a list, an empty one when this Launch asks for nothing, and
/// never goes back to none: the Box's sessions may hold what an earlier token reached, so it
/// stays its launcher's alone (`BoxRecord::audience`).
pub async fn note_asked(record: &BoxRecord, asked: &Siblings) -> laravel::Result<()> {
    let stored = StoredSiblings::of(asked)?;
    let boxes = if asked.is_empty() {
        BoxRecord::query().filter(BoxRecord::id.eq(record.id) & BoxRecord::github_siblings.is_not_null())
    } else {
        BoxRecord::query().filter(BoxRecord::id.eq(record.id))
    };
    update!(boxes {
        github_siblings: stored
    })
    .await?;

    Ok(())
}

/// Notes on the Box's record what this Launch's `kitchen-setup.toml` says of container packages,
/// which every renewal asks for again.
pub async fn note_packages(record: &BoxRecord, packages: Packages) -> laravel::Result<()> {
    if record.github_packages.as_deref() == packages.stored() {
        return Ok(());
    }
    let stored = packages.stored().map(str::to_owned);
    update!(BoxRecord::query().filter(BoxRecord::id.eq(record.id)) {
        github_packages: stored
    })
    .await?;

    Ok(())
}

/// How often a Launch reads a Box's secrets again when another Launch or a renewal changed them
/// between its read and its write.
const OFFER_TRIES: u32 = 5;

/// Before the secrets go to the Box: the secret this Launch sends, which renews from now on
/// beside the one the Box holds. A Launch that fails after this leaves a running Box its working
/// secret.
///
/// When a Launch before this one offered a secret that the Box has not proved yet, the Box may
/// hold it already, so this Launch sends that one again and makes no third. The Kitchen keeps a
/// pending secret encrypted for that, until it is proved.
///
/// A secret is for one repository id. When GitHub knows the repository by `repository_id` and
/// knew it by another at the last Launch, it was created again under its name, and the old
/// secrets end here.
///
/// Another Launch of the same Box, or a renewal, may change the Box's secrets while this runs.
/// So each try decides from one read and writes only if the record still holds what it read
/// ([`offer_as_read`]); otherwise it reads again.
pub async fn offer(record: &BoxRecord, repository_id: u64) -> laravel::Result<RenewalSecret> {
    for _ in 0..OFFER_TRIES {
        let read = BoxRecord::find_or_fail(record.id).await?;
        if let Some(sent) = offer_as_read(&read, repository_id).await? {
            return Ok(sent);
        }
    }

    Err(laravel::Error::msg(format!(
        "the renewal secrets of the Box {} kept changing while a Launch offered a new one",
        record.machine
    )))
}

/// One try of [`offer`], deciding from what `read` held. `None`, and nothing written, when the
/// Box's secrets or its repository id are no longer what `read` held.
pub async fn offer_as_read(read: &BoxRecord, repository_id: u64) -> laravel::Result<Option<RenewalSecret>> {
    let new = RenewalSecret::generate();
    let repository = if read.github_repository_id == Some(repository_id) {
        handover::Repository::Same
    } else {
        handover::Repository::Other
    };
    let (state, sends) = Handover::of(
        read.github_renewal_hash.as_deref(),
        read.github_renewal_next_hash.as_deref(),
    )
    .offered(new.hash(), repository);
    if sends == Sends::Pending {
        // Sent as read, with no check at the send: the secret stays the pending or the current
        // one until another Launch offers, and no other Launch of this Box runs beside this one
        // (`jobs::lost`).
        match read.github_renewal_next.as_ref().map(PendingSecret::open) {
            Some(Ok(pending)) => return Ok(Some(RenewalSecret(pending))),
            // The pending secret cannot be read, as after a change of `APP_KEY`. A Box that
            // holds it loses it here and gets the new one when this Launch writes it.
            _ => tracing::warn!(
                r#box = %read.machine,
                "a Box's pending renewal secret could not be read and is replaced"
            ),
        }
    }

    let written = update!(BoxRecord::query().filter(as_read(read)) {
        github_renewal_hash: state.current().map(|hash| hash.as_str().to_owned()),
        github_renewal_next_hash: new.hash().as_str().to_owned(),
        github_renewal_next: PendingSecret::seal(new.as_str())?,
        github_repository_id: repository_id,
    })
    .await?;

    Ok((written == 1).then_some(new))
}

/// Holds for the Box's record for as long as it holds the whole state `read` held: the hash of
/// the Box's secret, the hash of the pending one, and the repository's id. A check of the
/// pending hash alone lets a write through after another Launch's secret came and was proved in
/// between, and that write would put back the secret the proof ended.
fn as_read(read: &BoxRecord) -> Condition {
    let current = match &read.github_renewal_hash {
        Some(current) => BoxRecord::github_renewal_hash.eq(current),
        None => BoxRecord::github_renewal_hash.is_null(),
    };
    let pending = match &read.github_renewal_next_hash {
        Some(pending) => BoxRecord::github_renewal_next_hash.eq(pending),
        None => BoxRecord::github_renewal_next_hash.is_null(),
    };
    let repository = match read.github_repository_id {
        Some(id) => BoxRecord::github_repository_id.eq(id),
        None => BoxRecord::github_repository_id.is_null(),
    };

    BoxRecord::id.eq(read.id) & current & pending & repository
}

/// The Box proved that it holds the secret with this hash: the Launch saw the Box's signal that
/// it wrote its secrets, or a renewal arrived with the secret. When it is a pending one, it
/// becomes its Box's only secret and the one before it renews nothing any more, and the answer
/// is `true`. Otherwise nothing changes, so a proof that arrives twice, or late, is harmless.
///
/// One statement, which reads nothing first: whatever else changes the record at the same time,
/// the promotion happens whole or not at all.
pub async fn proved(hash: &SecretHash) -> laravel::Result<bool> {
    let boxes = BoxRecord::query().filter(BoxRecord::github_renewal_next_hash.eq(hash.as_str()));
    let promoted = update!(boxes {
        github_renewal_hash: hash.as_str(),
        github_renewal_next_hash: None::<String>,
        github_renewal_next: None::<PendingSecret>,
    })
    .await?;

    Ok(promoted == 1)
}

/// Why a renewal gives no token.
#[derive(Debug, thiserror::Error)]
pub enum RenewalRefused {
    /// No Box has this secret: it is wrong, its Box was deleted, or the Box proved a newer one.
    #[error("The Kitchen knows no Box with this renewal secret. Launch the Box again to get a new one.")]
    Unknown,
    #[error("The Box's launcher is no longer a member of the organization, so the Box gets no GitHub token.")]
    LauncherLeft,
    #[error(
        "The Kitchen could not confirm for {hours} hours that {login} is still a member of the organization, so the Box gets no GitHub token now. When {login} signs in to the Kitchen, the Box renews again.",
        hours = membership::CEILING_HOURS,
        login = .0
    )]
    LauncherUnconfirmed(String),
    #[error(
        "{login} can no longer read {repository} on GitHub, so the Box they launched gets no GitHub token. When {login} has access again, the Box renews again."
    )]
    LauncherLostAccess { login: String, repository: Repository },
    #[error(
        "{repository} is no longer the repository this Box was launched for, or the Kitchen's GitHub App no longer reaches it, or its organization was renamed: the Kitchen finds no installation of its App on {owner} that gives a token for the repository with the id {id}. A repository that was deleted and created again under its name, or moved out of its organization, is another repository to GitHub. The Kitchen finds the App's installation by the organization's name, so after a rename of the organization a Box launched before it renews nothing. Launch the Box again.",
        owner = repository.owner()
    )]
    RepositoryGone { repository: Repository, id: u64 },
    /// GitHub did not answer, or answered something the Kitchen cannot read. That is never a
    /// yes: the Box asks again.
    #[error(
        "The Kitchen could not ask GitHub what {login} may do on {repository} now, or got no token from it, so the Box gets no GitHub token yet. The Box asks again."
    )]
    GitHubFailed { login: String, repository: Repository },
    #[error(transparent)]
    Token(BoxTokenRefused),
    /// `launcher` mode: the launcher signed out, was cut off, or GitHub ended their grant.
    #[error(
        "The Kitchen no longer holds a GitHub sign-in of {0}, so the Box they launched gets no GitHub token. {0} can launch the Box again after signing in to the Kitchen."
    )]
    NoGrant(String),
}

impl RenewalRefused {
    /// Whether asking again soon may give a token: GitHub failed, or an owner has yet to accept
    /// a permission. Every other refusal stands until a person changes something.
    pub fn is_for_now(&self) -> bool {
        matches!(self, Self::GitHubFailed { .. } | Self::Token(_))
    }

    /// One word for the log.
    fn outcome(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown secret",
            Self::LauncherLeft => "launcher left the organization",
            Self::LauncherUnconfirmed(_) => "membership not confirmed",
            Self::LauncherLostAccess { .. } => "launcher has no access",
            Self::RepositoryGone { .. } => "repository gone",
            Self::GitHubFailed { .. } => "GitHub failed",
            Self::Token(_) => "App cannot mint",
            Self::NoGrant(_) => "no grant",
        }
    }
}

/// A Box renews its token. The secret finds the Box's record, and a renewal with the pending
/// secret proves that the Box holds it, whatever else the renewal comes to. The launcher must
/// still be a member of the organization (the rule a CLI token follows, which cuts off a person
/// who left), and GitHub is asked what the launcher may do on the repository now: write or more
/// mints the write set, read the read-only set, nothing refuses. The token is for the repository
/// GitHub knows by the record's id.
///
/// Every renewal is logged with its Box, the caller's address as the Kitchen sees it, and
/// whether the secret was the Box's current or its next one. Never the secret, its hash or the
/// token.
pub async fn renew(secret: &str, client: IpAddr) -> laravel::Result<Result<BoxGitHubToken, RenewalRefused>> {
    let (matched, record) = by_secret(secret).await?;
    let Some(record) = record else {
        tracing::info!(
            %client,
            secret = "unknown",
            outcome = RenewalRefused::Unknown.outcome(),
            "a Box's GitHub token renewal was refused"
        );
        return Ok(Err(RenewalRefused::Unknown));
    };

    let renewed = renew_for(&record).await?;
    let (owner, repo) = record.owner_and_repo()?;
    let repository = format!("{owner}/{repo}");
    match &renewed {
        // What became of each sibling is for the operator alone: no page shows a renewal.
        Ok(BoxGitHubToken::Installation(token)) if record.github_siblings.is_some() => {
            let (reached, out, unknown) = token.siblings().operator_words();
            tracing::info!(
                r#box = %record.machine,
                %repository,
                %client,
                secret = matched.word(),
                outcome = "renewed",
                siblings_reached = reached,
                siblings_out = %out,
                siblings_unknown = %unknown,
                "a Box renewed its GitHub token"
            );
        }
        Ok(_) => tracing::info!(
            r#box = %record.machine,
            %repository,
            %client,
            secret = matched.word(),
            outcome = "renewed",
            "a Box renewed its GitHub token"
        ),
        Err(refused) => tracing::info!(
            r#box = %record.machine,
            %repository,
            %client,
            secret = matched.word(),
            outcome = refused.outcome(),
            "a Box's GitHub token renewal was refused"
        ),
    }

    Ok(renewed)
}

async fn by_secret(secret: &str) -> laravel::Result<(Matched, Option<BoxRecord>)> {
    let hash = SecretHash::of(secret);
    // The promotion first, in its one statement, and then one read by the one column. Reading
    // first and promoting after would act on a record that a Launch or another renewal may have
    // changed in between, and two reads, one per column, would miss a secret that was promoted
    // between them.
    let matched = if proved(&hash).await? {
        Matched::Next
    } else {
        Matched::Current
    };
    let record = BoxRecord::first_where(BoxRecord::github_renewal_hash.eq(hash.as_str())).await?;

    Ok((matched, record))
}

/// Why a Box's launcher no longer stands behind what the Box asks for: a renewal and a grant
/// refuse for the same reasons, each in its own words.
enum NoLauncher {
    /// The record has no launcher or no repository id: the Box is none the Kitchen serves.
    Unknown,
    Left,
    Unconfirmed(String),
}

impl From<NoLauncher> for RenewalRefused {
    fn from(refused: NoLauncher) -> Self {
        match refused {
            NoLauncher::Unknown => Self::Unknown,
            NoLauncher::Left => Self::LauncherLeft,
            NoLauncher::Unconfirmed(login) => Self::LauncherUnconfirmed(login),
        }
    }
}

/// The Box's launcher and its repository's id, while the launcher is still a member of the
/// organization: the rule a CLI token follows, which cuts off a person who left.
async fn launcher_of(record: &BoxRecord) -> laravel::Result<Result<(User, u64), NoLauncher>> {
    let (Some(launcher), Some(id)) = (User::find(record.user_id).await?, record.github_repository_id) else {
        return Ok(Err(NoLauncher::Unknown));
    };

    Ok(match membership::standing(&launcher).await? {
        Standing::Served => Ok((launcher, id)),
        Standing::Left => Err(NoLauncher::Left),
        Standing::Refused(_) => Err(NoLauncher::Unconfirmed(launcher.login)),
    })
}

async fn renew_for(record: &BoxRecord) -> laravel::Result<Result<BoxGitHubToken, RenewalRefused>> {
    let (launcher, id) = match launcher_of(record).await? {
        Ok(found) => found,
        Err(refused) => return Ok(Err(refused.into())),
    };

    // A Box for a link holds no renewal secret, so none leads here.
    let Some(repository) = record.target()?.repository().cloned() else {
        return Ok(Err(RenewalRefused::Unknown));
    };
    // A Box that got its launcher's token renews it from the grant while the Kitchen is in
    // `launcher` mode. Back in `app` mode it gets the App's token, as every other Box.
    if record.launcher_token && BoxTokenMode::now() == BoxTokenMode::Launcher {
        return Ok(match github_grant::current(&launcher).await? {
            Ok(token) => Ok(BoxGitHubToken::Launcher(token)),
            Err(GrantRefused::Gone) => Err(RenewalRefused::NoGrant(launcher.login)),
            Err(GrantRefused::GitHubFailed) => Err(RenewalRefused::GitHubFailed {
                login: launcher.login,
                repository,
            }),
        });
    }

    let asked = record.siblings();
    let reach = BoxReach {
        own: BoxRepository { id, name: &repository },
        siblings: &asked,
        packages: record.packages(),
    };
    let refused = match github_app::renewed_box_token(reach, &launcher).await {
        Ok(Ok(token)) => return Ok(Ok(BoxGitHubToken::Installation(token))),
        Ok(Err(RenewedRefused::NoAccess)) => RenewalRefused::LauncherLostAccess {
            login: launcher.login,
            repository,
        },
        Ok(Err(RenewedRefused::Token(BoxTokenRefused::Unavailable(AppUnavailable::NotInstalled { .. })))) => {
            RenewalRefused::RepositoryGone { repository, id }
        }
        Ok(Err(RenewedRefused::Token(refused))) => RenewalRefused::Token(refused),
        // An error is GitHub's, or the Kitchen's while asking it. It is never an allow, and
        // never a reason to mint from what an earlier answer said.
        Err(error) => {
            tracing::warn!(r#box = %record.machine, %error, "GitHub could not be asked for a Box's renewal");
            RenewalRefused::GitHubFailed {
                login: launcher.login,
                repository,
            }
        }
    };

    Ok(Err(refused))
}
