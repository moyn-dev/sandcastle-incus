//! The token a Box holds (#296): the App's installation token for the Box's repository, at what
//! its launcher may do there. A Launch knows the launcher's access from the launcher's own
//! token. A renewal has no person's token, so the App asks GitHub itself what the launcher may
//! do on the repository now.
//!
//! A repository's `kitchen-setup.toml` may ask for sibling repositories of the same owner
//! (`[github] repositories`). The one token then also reaches each sibling where the launcher
//! has at least the token's access ([`admits`]), asked of GitHub at this mint and at no other
//! time. A sibling the launcher may not use is left out; the Box's own repository never depends
//! on one.

use futures_util::{StreamExt, stream};
use laravel::auth::social::Token;
use laravel::http::client;
use laravel::time::{Timestamp, ToSpan};
use serde::Deserialize;

use super::installations::{
    self, AppUnavailable, InstallationToken, Minted, Named, Reach, RepositoryReader, accept_url, install_url,
};
use super::manifest::{BoxAccess, BoxWants, PACKAGES, admits, box_permissions};
use crate::actions::github::{self, Repository, RepositoryAccess};
use crate::actions::launch::{Packages, SiblingName, Siblings};
use crate::models::{GitHubInstallation, User};

/// What the token that asks about a person's access to a repository may do, and nothing else.
/// GitHub lists the question under "Metadata", read.
const METADATA: &[(&str, &str)] = &[("metadata", "read")];

/// How long GitHub has to answer about the launcher. A Box waits for it.
const ACCESS_SECONDS: i64 = 10;

/// How far ahead a Box is told its token ends when GitHub could not say whether a sibling
/// repository is the launcher's to use. `github-token.sh` renews within ten minutes of the end,
/// so the Box asks again in about five and not in an hour.
const SOON_MINUTES: i64 = 15;

/// How many sibling repositories GitHub is asked about at once.
const AT_ONCE: usize = 4;

/// The token a Box holds: the App's, for the Box's repository and the sibling repositories
/// [`BoxToken::siblings`] names as reached, for an hour.
///
/// Only [`Reaching::exactly`] makes one from a mint, after GitHub's answer named exactly the
/// repositories the Kitchen asked for.
#[derive(Debug, Clone)]
pub struct BoxToken {
    pub token: InstallationToken,
    /// What the Box is told: GitHub's end of the token, or sooner when a sibling's answer was an
    /// error. Never later than GitHub's.
    pub expires_at: Timestamp,
    /// Whether GitHub gave the token `packages: read`: it pulls the owner's container images.
    pub packages: bool,
    siblings: SiblingsNow,
}

impl BoxToken {
    fn handed(token: InstallationToken, ends_at: Timestamp, siblings: SiblingsNow, packages: bool) -> Self {
        let soon = Timestamp::from(laravel::now()) + SOON_MINUTES.minutes();

        Self {
            token,
            expires_at: if siblings.any_unknown() {
                ends_at.min(soon)
            } else {
                ends_at
            },
            packages,
            siblings,
        }
    }

    /// What this mint found for each sibling repository the Box asked for.
    pub fn siblings(&self) -> &SiblingsNow {
        &self.siblings
    }
}

/// A sibling repository whose launcher's access GitHub confirmed during this mint. Only the two
/// sibling checks make one, each right after GitHub answered, so none can come from a record.
#[derive(Debug, Clone)]
struct Confirmed {
    asked: SiblingName,
    id: u64,
    /// The name GitHub answered the check under. The mint must answer the same for the id.
    full_name: String,
}

/// Why a sibling repository is not in the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    /// The launcher has access there, and less than the token's.
    Less,
    /// Nothing there for whoever asked: no such repository, or none they may see.
    Hidden,
    /// The name leads to a repository of another owner now.
    Elsewhere,
    /// It is the Box's own repository, which the token reaches anyway.
    Own,
    /// The name leads to a repository an earlier name of the list leads to. The token reaches
    /// it under that name, and a mint names each repository once.
    Same,
    /// GitHub answered an error. That is never an allow and never "no access": the name is left
    /// out now and asked about again soon.
    Unknown,
}

impl Out {
    fn word(self) -> &'static str {
        match self {
            Self::Less => "less",
            Self::Hidden => "hidden",
            Self::Elsewhere => "elsewhere",
            Self::Own => "own",
            Self::Same => "same",
            Self::Unknown => "unknown",
        }
    }
}

/// What one mint found for every sibling repository a Box asked for: reached, or why not.
#[derive(Debug, Clone, Default)]
pub struct SiblingsNow {
    confirmed: Vec<Confirmed>,
    out: Vec<(SiblingName, Out)>,
    /// Each name left out as [`Out::Same`], with the earlier name that leads to its repository.
    same: Vec<(SiblingName, SiblingName)>,
}

/// One name's answer.
enum Verdict {
    In { id: u64, full_name: String },
    Out(Out),
}

impl SiblingsNow {
    fn of(answers: Vec<(SiblingName, Verdict)>) -> Self {
        let mut now = Self::default();
        for (asked, verdict) in answers {
            match verdict {
                // By id, never by name: after a rename two names lead to one repository.
                Verdict::In { id, full_name } => match now.confirmed.iter().find(|earlier| earlier.id == id) {
                    Some(earlier) => {
                        now.same.push((asked.clone(), earlier.asked.clone()));
                        now.out.push((asked, Out::Same));
                    }
                    None => now.confirmed.push(Confirmed { asked, id, full_name }),
                },
                Verdict::Out(out) => now.out.push((asked, out)),
            }
        }

        now
    }

    fn all_unknown(asked: &Siblings) -> Self {
        Self {
            out: asked.iter().map(|name| (name.clone(), Out::Unknown)).collect(),
            ..Self::default()
        }
    }

    /// The same names after GitHub gave no token for them together: none is reached, and each
    /// is asked about again soon.
    fn doubted(self) -> Self {
        let mut out = self.out;
        out.extend(
            self.confirmed
                .into_iter()
                .map(|confirmed| (confirmed.asked, Out::Unknown)),
        );

        Self {
            confirmed: Vec::new(),
            out,
            same: self.same,
        }
    }

    fn any_unknown(&self) -> bool {
        self.out.iter().any(|(_, out)| *out == Out::Unknown)
    }

    /// The names the token reaches, as the file wrote them.
    pub fn reached(&self) -> impl Iterator<Item = &SiblingName> {
        self.confirmed.iter().map(|confirmed| &confirmed.asked)
    }

    /// The names the token does not reach, each with why.
    pub fn left_out(&self) -> impl Iterator<Item = (&SiblingName, Out)> {
        self.out.iter().map(|(name, out)| (name, *out))
    }

    /// What a Launch's log says about the siblings, after its line about the Box's own
    /// repository. It names a repository only as the file wrote it, never as GitHub answered,
    /// and gives one reason for every name that is left out, so it says of none whether it
    /// exists. The Box's own repository, named as a sibling, gets no word. A second name for a
    /// repository the token reaches gets a sentence of its own.
    pub fn launch_lines(&self, access: BoxAccess, owner: &str) -> Vec<String> {
        let listed = |names: Vec<&str>| names.join(", ");
        let reached: Vec<&str> = self.reached().map(SiblingName::as_str).collect();
        let left_out: Vec<&str> = self
            .left_out()
            .filter(|(_, out)| !matches!(out, Out::Own | Out::Same))
            .map(|(name, _)| name.as_str())
            .collect();

        let mut lines = Vec::new();
        if !reached.is_empty() {
            lines.push(format!("github: it also reaches {}", listed(reached)));
        }
        for (name, earlier) in &self.same {
            lines.push(format!(
                "github: {name} is the repository that {earlier} names too, so the token reaches it once, as {earlier}"
            ));
        }
        if !left_out.is_empty() {
            let why = match access {
                BoxAccess::Write => format!(
                    "the launcher has less than write access there or none, or {owner} has no such repository. One \
                     token has one access for all its repositories."
                ),
                BoxAccess::Read => {
                    format!("the launcher has no access there, or {owner} has no such repository.")
                }
            };
            lines.push(format!(
                "github: it does not reach {}. For each of them, {why}",
                listed(left_out)
            ));
        }

        lines
    }

    /// For the operator's log of a renewal: how many names are reached, which are left out and
    /// why (`studio:less,ghost:hidden`), and which GitHub could not be asked about.
    pub fn operator_words(&self) -> (usize, String, String) {
        let named = |unknown: bool| {
            self.left_out()
                .filter(|(_, out)| (*out == Out::Unknown) == unknown)
                .map(|(name, out)| {
                    if unknown {
                        name.to_string()
                    } else {
                        format!("{name}:{}", out.word())
                    }
                })
                .collect::<Vec<_>>()
                .join(",")
        };

        (self.confirmed.len(), named(false), named(true))
    }
}

/// Why the Kitchen gives a Box no token. There is no other token to give it instead: a Box never
/// gets a person's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoxTokenRefused {
    #[error("{0} A Box gets its GitHub token from the Kitchen's own GitHub App.")]
    Unavailable(AppUnavailable),
    #[error(
        "The Kitchen's GitHub App installation on {account} has not granted {}, which a Box needs. An owner of {account} accepts {} on GitHub at {accept_url}. The Kitchen's GitHub App page (/admin/github-app) lists what is missing.",
        missing.join(", "),
        if missing.len() == 1 { "it" } else { "them" }
    )]
    NotGranted {
        account: String,
        missing: Vec<String>,
        accept_url: String,
    },
    #[error(
        "GitHub gave the Kitchen's GitHub App a token for {repository} alone, and none for it together with the sibling repositories its kitchen-setup.toml names. The App's installation may not reach one of them, or one changed while the Launch asked. Launch again. If it stays, an owner gives the App's installation those repositories on GitHub, or the name leaves kitchen-setup.toml."
    )]
    SiblingsNotReached { repository: Repository },
}

/// Why a renewal gives a Box no token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenewedRefused {
    Token(BoxTokenRefused),
    /// GitHub says the launcher has no access to the repository now.
    NoAccess,
}

/// The repository a Box's token is for. `id` is GitHub's, from its answer at the Launch
/// (`github::ResolvedRepository`) or from the Box's record since, and it alone decides which
/// repository the Box calls its own. `name` is the name the Box was launched under: its owner
/// says which installation mints, and whose repositories the siblings are.
#[derive(Debug, Clone, Copy)]
pub struct BoxRepository<'a> {
    pub id: u64,
    pub name: &'a Repository,
}

/// What a Box's token is asked to reach at a renewal: its own repository by id, the sibling
/// names on its record, and what its record says of container packages.
#[derive(Debug, Clone, Copy)]
pub struct BoxReach<'a> {
    pub own: BoxRepository<'a>,
    pub siblings: &'a Siblings,
    pub packages: Packages,
}

/// The repositories of one mint.
struct Reaching<'a> {
    own: BoxRepository<'a>,
    siblings: &'a [Confirmed],
}

impl Reaching<'_> {
    /// The Box's own first, then each sibling. A sibling that is the Box's own repository was
    /// left out as [`Out::Own`] and a second name for one sibling as [`Out::Same`], so no id is
    /// there twice.
    fn ids(&self) -> Vec<u64> {
        std::iter::once(self.own.id)
            .chain(self.siblings.iter().map(|sibling| sibling.id))
            .collect()
    }

    /// The only way from a mint to a [`BoxToken`]. `minted` came from [`mint`] for
    /// [`Self::ids`], which hands out nothing unless GitHub's answer names exactly those ids.
    /// Here each sibling must also bear the name its launcher's access was asked under: the
    /// check went by name and the mint by id, and a repository renamed in between, with another
    /// one taking the name, would otherwise pass for the one that was checked.
    fn exactly(&self, minted: Minted, found: SiblingsNow) -> laravel::Result<BoxToken> {
        for sibling in self.siblings {
            let named = minted
                .repositories
                .iter()
                .find(|repository| repository.id == sibling.id);
            if !named.is_some_and(|repository| repository.full_name.eq_ignore_ascii_case(&sibling.full_name)) {
                return Err(laravel::Error::msg(format!(
                    "GitHub minted a token for the id {} that is not {}, which the launcher's access was asked \
                     about. It was handed to nobody.",
                    sibling.id, sibling.full_name
                )));
            }
        }

        let packages = minted.permissions.missing(&[PACKAGES]).is_empty();

        Ok(BoxToken::handed(minted.token, minted.expires_at, found, packages))
    }
}

/// What a sibling that GitHub gives no token for does to the mint.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SiblingTrouble {
    /// At a Launch: nothing exists yet and a person is watching, so the Launch stops.
    Stops,
    /// At a renewal: the Box keeps the token for its own repository, without the siblings, and
    /// asks again soon.
    LeavesThemOut,
}

/// At a Launch: which of the sibling repositories the file asks for the launcher may use at
/// `access`, asked now with the launcher's own token. An error of GitHub is returned as one, so
/// the Launch stops before a Machine exists.
pub async fn siblings_at_launch(
    token: &Token,
    own: BoxRepository<'_>,
    access: BoxAccess,
    asked: &Siblings,
) -> laravel::Result<SiblingsNow> {
    let owner = own.name.owner();
    let answers: Vec<laravel::Result<(SiblingName, Verdict)>> = stream::iter(asked.iter().cloned().collect::<Vec<_>>())
        .map(|name| async move {
            let sibling: Repository = format!("{owner}/{name}").parse()?;
            let verdict = match github::resolve(token, &sibling).await? {
                None => Verdict::Out(Out::Hidden),
                Some((resolved, theirs)) => {
                    verdict(owner, own.id, access, resolved.id(), resolved.repository(), theirs)
                }
            };

            Ok((name, verdict))
        })
        .buffered(AT_ONCE)
        .collect()
        .await;

    Ok(SiblingsNow::of(answers.into_iter().collect::<laravel::Result<_>>()?))
}

/// At a bake (#395), which has no launcher: which of the sibling repositories the file asks for
/// the App's installation reaches, asked with the App's token for the metadata of the owner's
/// repositories. A bake hands its token to no person: what a Box of the repository gets from the
/// image is decided at each Launch, by that launcher's own siblings. A name GitHub does not
/// answer about is [`Out::Unknown`] and left out.
pub async fn siblings_for_bake(own: BoxRepository<'_>, asked: &Siblings) -> SiblingsNow {
    if asked.is_empty() {
        return SiblingsNow::default();
    }
    let owner = own.name.owner();
    let reader = match installations::repository_reader(owner).await {
        Ok(Some(reader)) => reader,
        Ok(None) => return SiblingsNow::all_unknown(asked),
        Err(error) => {
            tracing::warn!(repository = %own.name, %error, "no token to ask about a bake's sibling repositories with");
            return SiblingsNow::all_unknown(asked);
        }
    };
    let reader = &reader;

    let answers = stream::iter(asked.iter().cloned().collect::<Vec<_>>())
        .map(|name| async move {
            let named = async {
                let sibling: Repository = format!("{owner}/{name}").parse()?;
                reader.named(&sibling).await
            };
            let verdict = match named.await {
                Ok(Named::Repository(resolved)) if !resolved.repository().owner().eq_ignore_ascii_case(owner) => {
                    Verdict::Out(Out::Elsewhere)
                }
                Ok(Named::Repository(resolved)) if resolved.id() == own.id => Verdict::Out(Out::Own),
                Ok(Named::Repository(resolved)) => Verdict::In {
                    id: resolved.id(),
                    full_name: resolved.repository().to_string(),
                },
                Ok(Named::Nothing | Named::Unseen) => Verdict::Out(Out::Hidden),
                Err(error) => {
                    tracing::warn!(repository = %own.name, sibling = %name, %error, "GitHub could not be asked about a bake's sibling repository");
                    Verdict::Out(Out::Unknown)
                }
            };

            (name, verdict)
        })
        .buffered(AT_ONCE)
        .collect()
        .await;

    SiblingsNow::of(answers)
}

/// The answer for a name that leads to the repository `found`, where the launcher has `theirs`.
fn verdict(owner: &str, own: u64, access: BoxAccess, id: u64, found: &Repository, theirs: RepositoryAccess) -> Verdict {
    if !found.owner().eq_ignore_ascii_case(owner) {
        Verdict::Out(Out::Elsewhere)
    } else if id == own {
        Verdict::Out(Out::Own)
    } else if admits(access, theirs) {
        Verdict::In {
            id,
            full_name: found.to_string(),
        }
    } else if theirs == RepositoryAccess::None {
        Verdict::Out(Out::Hidden)
    } else {
        Verdict::Out(Out::Less)
    }
}

/// Mints a Box's token at a Launch: for the repository and the siblings [`siblings_at_launch`]
/// confirmed, with [`box_permissions`] at the launcher's access, never cached, so no two Boxes
/// share one. Simulated GitHub hands out a token of the same shape that reaches nothing.
pub async fn box_token(
    own: BoxRepository<'_>,
    access: BoxAccess,
    siblings: SiblingsNow,
    packages: Packages,
) -> laravel::Result<Result<BoxToken, BoxTokenRefused>> {
    if github::is_simulated() {
        return Ok(Ok(simulated(own.name, siblings, packages).await?));
    }

    token_for(own, &box_permissions(access, packages), siblings, SiblingTrouble::Stops).await
}

/// Mints a Box's token at a renewal, at what `launcher` may do on the repository now. GitHub is
/// asked with the App's own token for the repository's metadata; nothing a Launch found is
/// used. An answer GitHub does not give is an error, never an access.
///
/// The sibling repositories on the Box's record are asked about one by one, and none of them
/// can cost the Box the token for its own repository: a sibling the launcher may not use is
/// left out, and one GitHub fails to answer about is left out and asked about again soon.
pub async fn renewed_box_token(
    reach: BoxReach<'_>,
    launcher: &User,
) -> laravel::Result<Result<BoxToken, RenewedRefused>> {
    let own = reach.own;
    if github::is_simulated() {
        let Some(access) = BoxAccess::of(github::simulated_access(&launcher.login, own.name).await?) else {
            return Ok(Err(RenewedRefused::NoAccess));
        };
        let siblings = simulated_siblings(own.name, access, reach.siblings, launcher).await;

        return Ok(Ok(simulated(own.name, siblings, reach.packages).await?));
    }

    let asker = match mint(own, &[own.id], METADATA, &[]).await? {
        Ok(asker) => asker,
        Err(refused) => return Ok(Err(RenewedRefused::Token(refused))),
    };
    // The repository's name of today: the record's is the name at the Launch.
    let Some(now) = asker.repositories.first() else {
        return Err(laravel::Error::msg("GitHub named no repository for the App's token"));
    };
    let (theirs, login) = launcher_access(&asker.token, &now.full_name, launcher).await?;
    let Some(access) = BoxAccess::of(theirs) else {
        return Ok(Err(RenewedRefused::NoAccess));
    };
    // A Box that asked for no sibling sends GitHub nothing more than it did before siblings.
    let siblings = if reach.siblings.is_empty() {
        SiblingsNow::default()
    } else {
        siblings_at_renewal(own, access, reach.siblings, launcher.github_id, &login).await
    };

    Ok(token_for(
        own,
        &box_permissions(access, reach.packages),
        siblings,
        SiblingTrouble::LeavesThemOut,
    )
    .await?
    .map_err(RenewedRefused::Token))
}

/// The Box's token for its own repository and the confirmed siblings. When GitHub gives none
/// for them together, the Box's own repository is asked for alone, and `trouble` says what the
/// siblings' failure means.
async fn token_for(
    own: BoxRepository<'_>,
    wants: &BoxWants,
    siblings: SiblingsNow,
    trouble: SiblingTrouble,
) -> laravel::Result<Result<BoxToken, BoxTokenRefused>> {
    let alone = Reaching { own, siblings: &[] };
    if siblings.confirmed.is_empty() {
        return Ok(
            match mint(own, &alone.ids(), &wants.required, &wants.if_granted).await? {
                Ok(minted) => Ok(alone.exactly(minted, siblings)?),
                Err(refused) => Err(refused),
            },
        );
    }

    let together = Reaching {
        own,
        siblings: &siblings.confirmed,
    };
    let with_siblings = match mint(own, &together.ids(), &wants.required, &wants.if_granted).await {
        Ok(Ok(minted)) => together.exactly(minted, siblings.clone()).map(Ok),
        Ok(Err(refused)) => Ok(Err(refused)),
        Err(error) => Err(error),
    };
    match (with_siblings, trouble) {
        (Ok(Ok(token)), _) => Ok(Ok(token)),
        (Err(error), SiblingTrouble::Stops) => Err(error),
        // GitHub's refusal of the ids does not say which one it refuses.
        (Ok(Err(BoxTokenRefused::Unavailable(AppUnavailable::NotInstalled { .. }))), SiblingTrouble::Stops) => Ok(Err(
            match mint(own, &alone.ids(), &wants.required, &wants.if_granted).await? {
                Ok(_) => BoxTokenRefused::SiblingsNotReached {
                    repository: own.name.clone(),
                },
                Err(refused) => refused,
            },
        )),
        (Ok(Err(refused)), SiblingTrouble::Stops) => Ok(Err(refused)),
        (answer, SiblingTrouble::LeavesThemOut) => {
            match answer {
                Err(error) => {
                    tracing::warn!(repository = %own.name, %error, "no token for a Box's repository with its siblings")
                }
                Ok(Err(refused)) => {
                    tracing::warn!(repository = %own.name, %refused, "no token for a Box's repository with its siblings");
                }
                Ok(Ok(_)) => {}
            }
            Ok(
                match mint(own, &alone.ids(), &wants.required, &wants.if_granted).await? {
                    Ok(minted) => Ok(alone.exactly(minted, siblings.doubted())?),
                    Err(refused) => Err(refused),
                },
            )
        }
    }
}

/// At a renewal: which of the sibling repositories on the Box's record the launcher may use at
/// `access` now. The App asks, with one token for the metadata of the owner's repositories that
/// never leaves this function: which repository has the name, and what `login` may do there.
/// `login` is the launcher's login of today, settled by the question about the Box's own
/// repository.
///
/// It cannot fail. A name GitHub does not answer about is [`Out::Unknown`], and all of them are
/// when the App gets no token to ask with.
async fn siblings_at_renewal(
    own: BoxRepository<'_>,
    access: BoxAccess,
    asked: &Siblings,
    github_id: u64,
    login: &str,
) -> SiblingsNow {
    let owner = own.name.owner();
    let reader = match installations::repository_reader(owner).await {
        Ok(Some(reader)) => reader,
        Ok(None) => {
            tracing::warn!(repository = %own.name, "no token to ask about a Box's sibling repositories with");
            return SiblingsNow::all_unknown(asked);
        }
        Err(error) => {
            tracing::warn!(repository = %own.name, %error, "no token to ask about a Box's sibling repositories with");
            return SiblingsNow::all_unknown(asked);
        }
    };
    let reader = &reader;

    let answers = stream::iter(asked.iter().cloned().collect::<Vec<_>>())
        .map(|name| async move {
            let verdict = sibling_at_renewal(reader, own, access, &name, github_id, login)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(repository = %own.name, sibling = %name, %error, "GitHub could not be asked about a Box's sibling repository");
                    Verdict::Out(Out::Unknown)
                });

            (name, verdict)
        })
        .buffered(AT_ONCE)
        .collect()
        .await;

    SiblingsNow::of(answers)
}

async fn sibling_at_renewal(
    reader: &RepositoryReader,
    own: BoxRepository<'_>,
    access: BoxAccess,
    name: &SiblingName,
    github_id: u64,
    login: &str,
) -> laravel::Result<Verdict> {
    let owner = own.name.owner();
    let sibling: Repository = format!("{owner}/{name}").parse()?;
    let Named::Repository(resolved) = reader.named(&sibling).await? else {
        return Ok(Verdict::Out(Out::Hidden));
    };
    let found = resolved.repository();
    // Before the launcher is asked about: a repository of another owner is none of the App's.
    if !found.owner().eq_ignore_ascii_case(owner) {
        return Ok(Verdict::Out(Out::Elsewhere));
    }
    if resolved.id() == own.id {
        return Ok(Verdict::Out(Out::Own));
    }

    Ok(
        match asked(reader.token(), &found.to_string(), login, github_id).await? {
            Asked::NotTheirs => Verdict::Out(Out::Hidden),
            Asked::Access(theirs) => verdict(owner, own.id, access, resolved.id(), found, theirs),
        },
    )
}

/// Simulated GitHub's token for a Box, which reaches nothing, and its note of what a real one
/// would reach (`github::simulated_reach`).
async fn simulated(own: &Repository, siblings: SiblingsNow, packages: Packages) -> laravel::Result<BoxToken> {
    let reached: Vec<String> = siblings.reached().map(ToString::to_string).collect();
    github::note_simulated_reach(own, &reached).await?;

    Ok(BoxToken::handed(
        InstallationToken::simulated(),
        Timestamp::from(laravel::now()) + 1.hour(),
        siblings,
        packages != Packages::None,
    ))
}

/// A renewal's siblings as simulated GitHub answers: from what it was told the launcher may do
/// on each (`github::set_simulated_access`), by the rule the real answers go through.
async fn simulated_siblings(own: &Repository, access: BoxAccess, asked: &Siblings, launcher: &User) -> SiblingsNow {
    let mut answers = Vec::new();
    for (place, name) in asked.iter().enumerate() {
        let verdict = simulated_sibling(own, access, name, place as u64 + 1, launcher)
            .await
            .unwrap_or(Verdict::Out(Out::Unknown));
        answers.push((name.clone(), verdict));
    }

    SiblingsNow::of(answers)
}

async fn simulated_sibling(
    own: &Repository,
    access: BoxAccess,
    name: &SiblingName,
    id: u64,
    launcher: &User,
) -> laravel::Result<Verdict> {
    let sibling: Repository = format!("{}/{name}", own.owner()).parse()?;
    if sibling.same_as(own) {
        return Ok(Verdict::Out(Out::Own));
    }
    let theirs = github::simulated_access(&launcher.login, &sibling).await?;

    // Simulated GitHub has no ids here: a repository is its name, and no two names of a list
    // are one name.
    Ok(verdict(own.owner(), 0, access, id, &sibling, theirs))
}

/// A token of the App's installation on the repository's owner, for exactly the repositories
/// with these ids, that may do `wanted`, and `if_granted` where the installation has granted it.
/// A permission of `wanted` the installation has not granted, or a token GitHub narrowed below
/// it, is refused with what to accept. A token GitHub
/// says is for any other set of repositories is an error and reaches nobody
/// (`installations::mint`).
pub(super) async fn mint(
    repository: BoxRepository<'_>,
    ids: &[u64],
    wanted: &[(&str, &str)],
    if_granted: &[(&str, &str)],
) -> laravel::Result<Result<Minted, BoxTokenRefused>> {
    let Some(app) = super::stored().await? else {
        return Ok(Err(BoxTokenRefused::Unavailable(AppUnavailable::NoApp)));
    };
    // By the owner, not by the repository's name: the name may be an old one, and GitHub decides
    // by the id whether the installation reaches the repository.
    let on_owner = |installations: Vec<GitHubInstallation>| {
        installations.into_iter().find(|installation| {
            !installation.suspended && installation.account.eq_ignore_ascii_case(repository.name.owner())
        })
    };
    let not_installed = || {
        BoxTokenRefused::Unavailable(AppUnavailable::NotInstalled {
            repository: repository.name.clone(),
            install_url: install_url(&app.slug),
        })
    };
    let not_granted = |installation: &GitHubInstallation, missing: Vec<String>| BoxTokenRefused::NotGranted {
        account: installation.account.clone(),
        missing,
        accept_url: accept_url(installation),
    };

    // The records may be stale when a webhook was lost: GitHub is asked once before a refusal.
    let mut synced = false;
    let mut installation = on_owner(GitHubInstallation::all().await?);
    loop {
        let refused = match installation.take() {
            None => not_installed(),
            Some(found) => {
                let missing = found.permissions.missing(wanted);
                if !missing.is_empty() {
                    not_granted(&found, missing)
                } else if let Some(minted) = installations::mint(
                    &app,
                    found.installation_id,
                    Reach::Ids(ids),
                    &with_granted(wanted, if_granted, &found),
                )
                .await?
                {
                    let narrowed = minted.permissions.missing(wanted);
                    if !narrowed.is_empty() {
                        return Ok(Err(not_granted(&found, narrowed)));
                    }

                    return Ok(Ok(minted));
                } else {
                    not_installed()
                }
            }
        };
        if synced {
            return Ok(Err(refused));
        }
        synced = true;
        installation = on_owner(installations::sync(&app).await?);
    }
}

/// What GitHub said when asked about a login's access.
enum Asked {
    Access(RepositoryAccess),
    /// GitHub knows no such login, or the login is another account's now.
    NotTheirs,
}

/// What the launcher may do on the repository now, asked with the App's token. GitHub counts
/// every source of access: the repository, teams, the organization's base permission. It is
/// asked by login, and the Kitchen's record of a login goes stale when the person renames their
/// account, so a login that is unknown or another account's is looked up by the account's id
/// before the person counts as without access. The answer comes with the login it was given
/// for, which is the one to ask about the launcher by from then on.
pub(super) async fn launcher_access(
    token: &InstallationToken,
    full_name: &str,
    launcher: &User,
) -> laravel::Result<(RepositoryAccess, String)> {
    if let Asked::Access(access) = asked(token, full_name, &launcher.login, launcher.github_id).await? {
        return Ok((access, launcher.login.clone()));
    }
    let renamed = login_of(token, launcher.github_id)
        .await?
        .filter(|current| !current.eq_ignore_ascii_case(&launcher.login));
    let Some(current) = renamed else {
        return Ok((RepositoryAccess::None, launcher.login.clone()));
    };
    let access = match asked(token, full_name, &current, launcher.github_id).await? {
        Asked::Access(access) => access,
        Asked::NotTheirs => RepositoryAccess::None,
    };

    Ok((access, current))
}

async fn asked(token: &InstallationToken, full_name: &str, login: &str, github_id: u64) -> laravel::Result<Asked> {
    #[derive(Deserialize)]
    struct Answer {
        permission: String,
        user: Option<Account>,
    }
    #[derive(Deserialize)]
    struct Account {
        id: u64,
    }

    let response = get(token, &format!("/repos/{full_name}/collaborators/{login}/permission")).await?;
    // GitHub answers `200` with `none` for an account without access, and `404` for a login it
    // does not know. Every other refusal, a rate limit among them, says nothing about the person.
    match response.status().as_u16() {
        200..=299 => {}
        404 => return Ok(Asked::NotTheirs),
        status => {
            return Err(laravel::Error::msg(format!(
                "GitHub answered HTTP {status} for a person's access to a repository"
            )));
        }
    }
    let answer: Answer = response.json()?;
    // The answer names the account it is about. One that names none says nothing about the
    // launcher, and is no allow.
    let Some(account) = answer.user else {
        return Err(laravel::Error::msg(
            "GitHub answered a person's access to a repository without naming the account",
        ));
    };
    if account.id != github_id {
        return Ok(Asked::NotTheirs);
    }

    // GitHub reports `maintain` as `write` and `triage` as `read` here.
    Ok(Asked::Access(match answer.permission.as_str() {
        "admin" => RepositoryAccess::Admin,
        "write" => RepositoryAccess::Write,
        "read" => RepositoryAccess::Read,
        "none" => RepositoryAccess::None,
        other => {
            return Err(laravel::Error::msg(format!(
                "GitHub answered the permission {other:?}, which the Kitchen does not know"
            )));
        }
    }))
}

/// The login the account has now. `None` when GitHub knows no such account.
async fn login_of(token: &InstallationToken, github_id: u64) -> laravel::Result<Option<String>> {
    #[derive(Deserialize)]
    struct Account {
        login: String,
    }

    let response = get(token, &format!("/user/{github_id}")).await?;
    match response.status().as_u16() {
        200..=299 => Ok(Some(response.json::<Account>()?.login)),
        404 => Ok(None),
        status => Err(laravel::Error::msg(format!(
            "GitHub answered HTTP {status} for an account"
        ))),
    }
}

async fn get(token: &InstallationToken, path: &str) -> laravel::Result<client::Response> {
    Ok(client::get(format!("{}{path}", github::api_url()))
        .token(token.secret())
        .accept("application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .user_agent(&laravel::config().app.name)
        .timeout(ACCESS_SECONDS.seconds())
        .await?)
}

/// `wanted`, and each permission of `if_granted` the installation has granted.
fn with_granted<'a>(
    wanted: &[(&'a str, &'a str)],
    if_granted: &[(&'a str, &'a str)],
    installation: &GitHubInstallation,
) -> Vec<(&'a str, &'a str)> {
    wanted
        .iter()
        .chain(
            if_granted
                .iter()
                .filter(|permission| installation.permissions.missing(&[**permission]).is_empty()),
        )
        .copied()
        .collect()
}
