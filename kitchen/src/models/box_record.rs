use std::fmt;

use laravel::auth::social::Token;
use laravel::auth::{Access, policy};
use laravel::crypt;
use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::actions::boxes::{self, Audience};
use crate::actions::github::{self, RepositoryAccess};
use crate::actions::launch::{BoxName, LINK_KIND, Packages, RequestKey, Siblings, Target};
use crate::actions::reach::{self, TokenFrom};
use crate::actions::workstations::{BoxFacts, LinkChoice, StoredLinkChoice};
use crate::models::User;

/// The Kitchen's record of a Box: the Machine it launched for one Launch Target. The type is not
/// called `Box` because that name would hide Rust's own `Box` wherever it is imported.
#[model(table = "boxes")]
pub struct BoxRecord {
    pub id: u64,
    /// The Box's name, which is its Machine's name in the Launch Project.
    pub machine: String,
    /// The launcher.
    pub user_id: u64,
    owner: String,
    repo: String,
    /// `repo`, `issues` or `pull`, the words of `box.sh` and of the Kitchen's URLs.
    pub kind: String,
    pub number: Option<u64>,
    pub branch: String,
    /// The issue's or pull request's title, as of the last launch.
    pub title: Option<String>,
    /// When the last launch was started.
    pub launched_at: Timestamp,
    /// How the last finished launch ended. `None` until one has finished.
    pub last_launch: Option<LaunchResult>,
    /// When a pairing link was last given out.
    pub paired_at: Option<Timestamp>,
    /// What the last stop through the Kitchen found on the Box.
    pub work: Option<Work>,
    pub work_checked_at: Option<Timestamp>,
    /// Whether the issue or pull request is open, as GitHub's last webhook said. `None` for a
    /// repository's Box, and until a webhook arrives.
    pub target_state: Option<TargetState>,
    /// When GitHub last changed the issue or pull request, as of the newest webhook taken. A
    /// delivery that is older changes nothing.
    pub target_updated_at: Option<Timestamp>,
    /// SHA-256 hex of the renewal secret the Box proved it holds. The three fields are one
    /// state, which `actions::box_github::handover` reads and changes.
    #[serde(skip)]
    pub github_renewal_hash: Option<String>,
    /// The same for a secret a Launch sent that the Box has not proved yet. Both renew until it
    /// has.
    #[serde(skip)]
    pub github_renewal_next_hash: Option<String>,
    /// That pending secret, encrypted, so that the next Launch sends the same one again: the Box
    /// may hold it already. Gone once the Box proved it.
    #[serde(skip)]
    pub github_renewal_next: Option<PendingSecret>,
    /// GitHub's id of the repository the Box was launched for. A renewal mints for this id: a
    /// renamed repository keeps it, and one created again under the same name has another.
    pub github_repository_id: Option<u64>,
    /// The sibling repositories the last Launch's `kitchen-setup.toml` asked the Box's token to
    /// reach. What was asked, never what anyone may do: every mint asks GitHub again. `None`
    /// for a Box that never asked for one. Written by `actions::box_github::note_asked` alone.
    #[serde(skip)]
    pub github_siblings: Option<StoredSiblings>,
    /// What the last Launch's `kitchen-setup.toml` said of container packages: `read`, `none`,
    /// or `None` for no word, the default. Written by `actions::box_github::note_packages` alone.
    #[serde(skip)]
    pub github_packages: Option<String>,
    /// Stays true after removal or rotation. Sessions may still hold personal data.
    #[default]
    #[serde(skip)]
    pub personal_jot: bool,
    /// A Launch handed the Box its launcher's own GitHub token (`launcher` mode, #409). Stays
    /// true: the Box's sessions and a copied token may act as the launcher.
    #[default]
    #[serde(skip)]
    pub launcher_token: bool,
    /// The cache alias of the Dockerfile image (#472) the Box's Machine was created from, and
    /// the fingerprint it named then. `None` for a Box created from any other image, or before
    /// the Kitchen recorded it.
    #[serde(skip)]
    pub dockerfile_alias: Option<String>,
    #[serde(skip)]
    pub dockerfile_fingerprint: Option<String>,
    /// Which of the person's Boxes for the target this is (#547): 2 and up for another Box, whose
    /// name ends in `-i<instance>`, and `None` for the first, whose name has no suffix.
    pub instance: Option<u32>,
    /// The key the request for another Box carried, unique per person, so a retry finds this Box.
    #[serde(skip)]
    pub launch_request: Option<String>,
    /// The canonical link of a Box for a link (#613), whose `owner` and `repo` are empty.
    /// [`Self::target`] is the only reader of the three.
    #[default]
    #[serde(skip)]
    pub link_url: Option<String>,
    /// SHA-256 hex of the Link Box's read secret, which opens `/api/link/read` and nothing else.
    #[default]
    #[serde(skip)]
    pub read_secret_hash: Option<String>,
    /// The Box's Link to (ADR-0009, decision 5), with the Workstation it names. Read both with
    /// [`BoxRecord::link_to`].
    #[default]
    #[serde(skip)]
    pub link_choice: StoredLinkChoice,
    #[serde(skip)]
    pub link_workstation_id: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A Box's short visible ID (#421), `B-` and the id of its record: a handle for chat, issues and
/// the MCP endpoint. Record ids are never used again (SQLite `autoincrement`), so an ID names one
/// Box for good, and jobs and archives keep it after the record is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoxId(pub u64);

impl fmt::Display for BoxId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "B-{}", self.0)
    }
}

impl std::str::FromStr for BoxId {
    type Err = ();

    /// `B-42`, in either case. Nothing else: a bare number is no ID.
    fn from_str(typed: &str) -> Result<Self, ()> {
        let digits = typed
            .strip_prefix("B-")
            .or_else(|| typed.strip_prefix("b-"))
            .ok_or(())?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        digits.parse().map(Self).map_err(|_| ())
    }
}

impl Serialize for BoxId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// A renewal secret a Launch sent that its Box has not proved yet, as the record keeps it:
/// encrypted with `APP_KEY`. Its `Debug` prints neither the secret nor its ciphertext, so a
/// record in an error or a log line gives nothing to try against an `APP_KEY`.
///
/// Not `crypt::Encrypted<String>`, which decrypts when the record is read: one value that cannot
/// be read, as after a change of `APP_KEY`, would then fail every read of its Box. This one is
/// opened only by the Launch that sends it again, which replaces one it cannot read.
#[derive(Clone, PartialEq, Eq, Newtype)]
pub struct PendingSecret(String);

impl PendingSecret {
    pub fn seal(secret: &str) -> laravel::Result<Self> {
        Ok(Self(crypt::encrypt_string(secret)?))
    }

    pub fn open(&self) -> laravel::Result<String> {
        crypt::decrypt_string(&self.0)
    }
}

impl fmt::Debug for PendingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PendingSecret([encrypted])")
    }
}

/// [`Siblings`] as a Box's record keeps them: the names as a JSON list.
#[derive(Clone, Debug, PartialEq, Eq, Newtype)]
pub struct StoredSiblings(String);

impl StoredSiblings {
    pub fn of(asked: &Siblings) -> laravel::Result<Self> {
        Ok(Self(serde_json::to_string(asked)?))
    }

    /// Checked by the rules a file's list is checked by.
    fn read(&self) -> Option<Siblings> {
        let names: Vec<String> = serde_json::from_str(&self.0).ok()?;

        Siblings::of(&names).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum LaunchResult {
    Done,
    Failed,
}

/// Whether every clone on a Box has its commits pushed and its trees clean. Anything git could
/// not answer counts as not pushed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Work {
    Clean,
    NotPushed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum TargetState {
    Open,
    Closed,
    /// A pull request that was merged.
    Merged,
}

impl BoxRecord {
    /// What the Box is for. A record only ever holds a target that was valid when it was written.
    /// The only reader of `owner`, `repo` and `link_url` ([`Target::stored`]).
    pub fn target(&self) -> laravel::Result<Target> {
        Target::stored(
            &self.owner,
            &self.repo,
            &self.kind,
            self.number,
            self.link_url.as_deref(),
        )
    }

    /// The repository's owner and name as the jobs, archives and notes of this Box keep them:
    /// both empty for a Box for a link.
    pub fn owner_and_repo(&self) -> laravel::Result<(String, String)> {
        Ok(self.target()?.repository().map_or_else(Default::default, |repository| {
            (repository.owner().to_owned(), repository.name().to_owned())
        }))
    }

    /// The work note, if it was taken since the last launch: a launch may have brought new work.
    pub fn work_since_launch(&self) -> Option<Work> {
        self.work
            .filter(|_| self.work_checked_at.is_some_and(|at| at >= self.launched_at))
    }

    /// The sibling repositories the Box's token is asked to reach. None for a column that
    /// cannot be read: that must not cost the Box the token for its own repository.
    pub fn siblings(&self) -> Siblings {
        let Some(stored) = &self.github_siblings else {
            return Siblings::default();
        };
        stored.read().unwrap_or_else(|| {
            tracing::warn!(r#box = %self.machine, "a Box's sibling repositories could not be read and are left out");
            Siblings::default()
        })
    }

    /// What the Box's token asks of the owner's container packages at a renewal.
    pub fn packages(&self) -> Packages {
        Packages::from_stored(self.github_packages.as_deref())
    }

    /// Who besides its launcher the Box is for. Personal credentials, sibling access and the
    /// launcher's own GitHub token each restrict the Box permanently, including after a relaunch
    /// without them.
    pub fn audience(&self) -> Audience {
        Audience::alone(
            self.personal_jot || self.github_siblings.is_some() || self.launcher_token || self.kind == LINK_KIND,
        )
    }

    /// The Box's own Link to. A Box for a link (#613) is Don't link whatever a row says: a
    /// stranger's text drives it, and a Workstation's agents drive every Box on its list.
    pub fn link_to(&self) -> LinkChoice {
        if self.kind == LINK_KIND {
            return LinkChoice::DontLink;
        }
        LinkChoice::of(self.link_choice, self.link_workstation_id)
    }

    /// What resolving the Box's Workstation needs of it (`workstations::resolve`).
    pub fn link_facts(&self) -> BoxFacts<'_> {
        BoxFacts {
            user_id: self.user_id,
            owner: &self.owner,
            repo: &self.repo,
            repository_id: self.github_repository_id,
            choice: self.link_to(),
        }
    }

    /// The Box's visible ID. A relaunch keeps it; a launch after a delete gets a new one.
    pub fn box_id(&self) -> BoxId {
        BoxId(self.id)
    }

    pub fn name(&self) -> laravel::Result<BoxName> {
        Ok(self.machine.parse()?)
    }

    /// The person's Box of this name.
    pub async fn of(user: &User, name: &BoxName) -> laravel::Result<Option<Self>> {
        Self::first_where(Self::machine.eq(name.as_str()) & Self::user_id.eq(user.id)).await
    }

    /// The person's Box that a request with this key made (#547).
    pub async fn by_request(user: &User, key: &RequestKey) -> laravel::Result<Option<Self>> {
        Self::first_where(Self::user_id.eq(user.id) & Self::launch_request.eq(key.as_str())).await
    }

    /// Whether the Box is for `target`. A repository's owner and name compare without case.
    pub fn is_for(&self, target: &Target) -> laravel::Result<bool> {
        let own = self.target()?;
        Ok(match (&own, target) {
            (Target::Repository(own), Target::Repository(other)) => {
                own.to_string().eq_ignore_ascii_case(&other.to_string())
            }
            (own, other) => own == other,
        })
    }

    /// The branch of its own another Box of an issue or a pull request works on (#547), which
    /// `box.sh` is told; `None` for a first Box and a repository's.
    pub fn own_branch(&self) -> laravel::Result<Option<String>> {
        if self.instance.is_none() {
            return Ok(None);
        }

        let name = self.name()?;
        Ok(self
            .target()?
            .launch_target()
            .and_then(|target| target.another_branch(&name)))
    }
}

/// Who may do what with a Box, as a policy. The rule itself is `actions::boxes::decide`, which
/// the lists and the delete use too. Get the token with `actions::github::token(&session, &user)`.
pub struct BoxPolicy;

#[policy]
impl BoxPolicy {
    /// Seeing a Box, its sessions included: its launcher always, anyone else with read access to
    /// its repository, asked now. A Box the person may not see looks like no Box.
    pub async fn view(user: &User, record: &BoxRecord, token: &Token) -> laravel::Result<Access> {
        Ok(allow_or_no_box(Self::access(user, record, token).await?.can_see()))
    }

    /// Reaching a Box, which is a shell on it: an active member of the organization who is its
    /// launcher or can write to its repository, asked now. The rule is `actions::reach::lost`,
    /// which an open terminal asks again. To anyone else this way into the Box looks like no Box.
    pub async fn reach(user: &User, record: &BoxRecord, token: &Token) -> laravel::Result<Access> {
        let lost = reach::lost(user, record, TokenFrom::AtHand(token)).await?;

        Ok(allow_or_no_box(lost.is_none()))
    }
}

impl BoxPolicy {
    async fn access(user: &User, record: &BoxRecord, token: &Token) -> laravel::Result<boxes::Access> {
        let target = record.target()?;

        boxes::decide(user, record.user_id, record.audience(), async {
            match target.repository() {
                Some(repository) => github::repository_access(token, repository).await,
                None => Ok(RepositoryAccess::None),
            }
        })
        .await
    }
}

fn allow_or_no_box(allowed: bool) -> Access {
    if allowed {
        Access::allow()
    } else {
        Access::deny_as_not_found()
    }
}
