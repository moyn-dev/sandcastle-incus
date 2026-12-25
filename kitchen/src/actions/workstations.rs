//! Workstations (ADR-0008): which Box a person's Workstation links. [`resolve`] is pure: the
//! rows are read elsewhere and handed in, so every request computes the answer again from what
//! is stored. [`remove`] is the one way a Workstation goes.

use std::fmt;

use laravel::prelude::*;
use serde::{Deserialize, Serialize};

/// A Workstation's short visible ID, `W-` and the id of its row, as [`crate::models::BoxId`] is
/// a Box's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkstationId(pub u64);

impl fmt::Display for WorkstationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "W-{}", self.0)
    }
}

impl std::str::FromStr for WorkstationId {
    type Err = ();

    /// `W-3`, in either case. A bare number is no ID.
    fn from_str(typed: &str) -> Result<Self, ()> {
        let digits = typed
            .strip_prefix("W-")
            .or_else(|| typed.strip_prefix("w-"))
            .ok_or(())?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        digits.parse().map(Self).map_err(|_| ())
    }
}

impl Serialize for WorkstationId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// What a Workstation's T3 may do on a linked Box: T3's `--access` of `t3 environment link`, and
/// the scopes of the pairing code the Kitchen mints for it. Stored as T3's word.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    ReadOnly,
    ApprovalRequired,
    AutoAcceptEdits,
    #[default]
    Auto,
    FullAccess,
}

const READ: &str = "orchestration:read";
const OPERATE: &str = "orchestration:operate";

impl Access {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::ReadOnly,
        Self::ApprovalRequired,
        Self::AutoAcceptEdits,
        Self::FullAccess,
    ];

    /// T3's word (T3 0.1.17).
    pub fn as_flag(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ApprovalRequired => "approval-required",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::Auto => "auto",
            Self::FullAccess => "full-access",
        }
    }

    /// The scopes of the session a link at this access makes on the Box (ADR-0008, "Facts").
    pub fn scopes(self) -> &'static [&'static str] {
        match self {
            Self::ReadOnly => &[READ],
            Self::ApprovalRequired | Self::AutoAcceptEdits | Self::Auto => &[READ, OPERATE],
            Self::FullAccess => &[READ, OPERATE, "settings:write", "source-control:write"],
        }
    }
}

/// `boxes.link_choice` as stored. Read it with [`LinkChoice::of`], never alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
pub enum StoredLinkChoice {
    #[default]
    #[serde(rename = "auto")]
    Automatic,
    #[serde(rename = "none")]
    DontLink,
    #[serde(rename = "workstation")]
    Workstation,
}

/// A Box's own Link to (decision 5). It belongs to the Box and stays at a relaunch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkChoice {
    /// The person's rules decide.
    #[default]
    Automatic,
    DontLink,
    Workstation(WorkstationId),
}

impl LinkChoice {
    /// The choice from the Box's two columns. A Workstation choice whose Workstation was removed
    /// (`link_workstation_id` set to `NULL`) is Don't link (decision 8).
    pub fn of(stored: StoredLinkChoice, workstation_id: Option<u64>) -> Self {
        match (stored, workstation_id) {
            (StoredLinkChoice::Automatic, _) => Self::Automatic,
            (StoredLinkChoice::DontLink, _) | (StoredLinkChoice::Workstation, None) => Self::DontLink,
            (StoredLinkChoice::Workstation, Some(id)) => Self::Workstation(WorkstationId(id)),
        }
    }

    /// The two columns that hold the choice.
    pub fn columns(self) -> (StoredLinkChoice, Option<u64>) {
        match self {
            Self::Automatic => (StoredLinkChoice::Automatic, None),
            Self::DontLink => (StoredLinkChoice::DontLink, None),
            Self::Workstation(id) => (StoredLinkChoice::Workstation, Some(id.0)),
        }
    }
}

/// What a rule is about (decision 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum RuleScope {
    /// Subject `owner/repo`.
    Repository,
    /// Subject `owner`.
    Owner,
    /// Subject empty.
    EverythingElse,
}

/// One of a person's rules. `workstation` `None` is Don't link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub user_id: u64,
    pub scope: RuleScope,
    /// Lower case.
    pub subject: String,
    pub repository_id: Option<u64>,
    pub workstation: Option<WorkstationId>,
}

/// A Workstation and whose it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registered {
    pub id: WorkstationId,
    pub user_id: u64,
}

/// What resolution needs of a Box: its launcher, its repository as the record keeps it, and its
/// own choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoxFacts<'a> {
    pub user_id: u64,
    pub owner: &'a str,
    pub repo: &'a str,
    pub repository_id: Option<u64>,
    pub choice: LinkChoice,
}

impl Rule {
    fn matches(&self, facts: &BoxFacts) -> bool {
        match self.scope {
            RuleScope::Repository => match (self.repository_id, facts.repository_id) {
                (Some(rule), Some(of_box)) => rule == of_box,
                _ => {
                    let (owner, repo) = self.subject.split_once('/').unwrap_or((&self.subject, ""));
                    owner.eq_ignore_ascii_case(facts.owner) && repo.eq_ignore_ascii_case(facts.repo)
                }
            },
            RuleScope::Owner => self.subject.eq_ignore_ascii_case(facts.owner),
            RuleScope::EverythingElse => true,
        }
    }
}

/// The Workstation a Box belongs to, or `None` for Don't link (decision 7). The most specific
/// choice wins: the Box's own when it is not Automatic, then a repository rule, an owner rule and
/// everything else. Only the launcher's rules count, and a Workstation answers only when it is
/// the launcher's, whatever the rows say.
pub fn resolve(facts: &BoxFacts, rules: &[Rule], workstations: &[Registered]) -> Option<WorkstationId> {
    let chosen = match facts.choice {
        LinkChoice::DontLink => None,
        LinkChoice::Workstation(id) => Some(id),
        LinkChoice::Automatic => {
            let rule = |scope| {
                rules
                    .iter()
                    .find(|rule| rule.user_id == facts.user_id && rule.scope == scope && rule.matches(facts))
            };
            rule(RuleScope::Repository)
                .or_else(|| rule(RuleScope::Owner))
                .or_else(|| rule(RuleScope::EverythingElse))
                .and_then(|rule| rule.workstation)
        }
    }?;

    workstations
        .iter()
        .any(|workstation| workstation.id == chosen && workstation.user_id == facts.user_id)
        .then_some(chosen)
}

/// Removes a Workstation: its row goes, so its key fails at the next request, and its rules,
/// the Box choices that named it and its link rows fall to `NULL` through the foreign keys
/// (decision 8). The reconcile then ends its link sessions on every running Box; one that cannot
/// run now is left to the sweep.
pub async fn remove(workstation: &crate::models::Workstation) -> laravel::Result<()> {
    crate::models::Workstation::query()
        .filter(crate::models::Workstation::id.eq(workstation.id))
        .delete()
        .await?;
    crate::actions::workstation_links::reconcile_removed(workstation.id).await;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u64 = 1;
    const OTHER: u64 = 2;
    const BUSINESS: WorkstationId = WorkstationId(10);
    const PRIVATE: WorkstationId = WorkstationId(11);
    const THEIRS: WorkstationId = WorkstationId(12);

    fn workstations() -> Vec<Registered> {
        vec![
            Registered {
                id: BUSINESS,
                user_id: ME,
            },
            Registered {
                id: PRIVATE,
                user_id: ME,
            },
            Registered {
                id: THEIRS,
                user_id: OTHER,
            },
        ]
    }

    fn a_box(choice: LinkChoice) -> BoxFacts<'static> {
        BoxFacts {
            user_id: ME,
            owner: "Moyn-Dev",
            repo: "Kitchen",
            repository_id: Some(42),
            choice,
        }
    }

    fn rule(scope: RuleScope, subject: &str, workstation: Option<WorkstationId>) -> Rule {
        Rule {
            user_id: ME,
            scope,
            subject: subject.to_owned(),
            repository_id: None,
            workstation,
        }
    }

    #[test]
    fn the_most_specific_rule_wins() {
        let everything = rule(RuleScope::EverythingElse, "", Some(PRIVATE));
        let owner = rule(RuleScope::Owner, "moyn-dev", Some(BUSINESS));
        let repository = rule(RuleScope::Repository, "moyn-dev/kitchen", None);
        let facts = a_box(LinkChoice::Automatic);
        let all = workstations();

        assert_eq!(resolve(&facts, &[], &all), None, "no rule is Don't link");
        assert_eq!(resolve(&facts, std::slice::from_ref(&everything), &all), Some(PRIVATE));
        assert_eq!(
            resolve(&facts, &[everything.clone(), owner.clone()], &all),
            Some(BUSINESS)
        );
        assert_eq!(
            resolve(&facts, &[repository, owner, everything], &all),
            None,
            "a repository rule of Don't link does not fall through"
        );
    }

    #[test]
    fn a_boxs_own_choice_comes_before_every_rule() {
        let rules = [rule(RuleScope::Repository, "moyn-dev/kitchen", Some(BUSINESS))];
        let all = workstations();

        assert_eq!(
            resolve(&a_box(LinkChoice::Workstation(PRIVATE)), &rules, &all),
            Some(PRIVATE)
        );
        assert_eq!(resolve(&a_box(LinkChoice::DontLink), &rules, &all), None);
        assert_eq!(resolve(&a_box(LinkChoice::Automatic), &rules, &all), Some(BUSINESS));
    }

    #[test]
    fn a_changed_rule_changes_the_answer() {
        let facts = a_box(LinkChoice::Automatic);
        let all = workstations();

        let before = [rule(RuleScope::Owner, "moyn-dev", Some(BUSINESS))];
        let after = [rule(RuleScope::Owner, "moyn-dev", Some(PRIVATE))];

        assert_eq!(resolve(&facts, &before, &all), Some(BUSINESS));
        assert_eq!(resolve(&facts, &after, &all), Some(PRIVATE));
    }

    #[test]
    fn another_launchers_box_never_resolves_to_my_workstation() {
        let all = workstations();
        let theirs = BoxFacts {
            user_id: OTHER,
            ..a_box(LinkChoice::Automatic)
        };
        let my_rules = [rule(RuleScope::EverythingElse, "", Some(BUSINESS))];
        let their_rule_names_mine = [Rule {
            user_id: OTHER,
            ..rule(RuleScope::EverythingElse, "", Some(BUSINESS))
        }];

        assert_eq!(resolve(&theirs, &my_rules, &all), None);
        assert_eq!(resolve(&theirs, &their_rule_names_mine, &all), None);
        assert_eq!(
            resolve(
                &BoxFacts {
                    choice: LinkChoice::Workstation(BUSINESS),
                    ..theirs.clone()
                },
                &[],
                &all
            ),
            None,
            "the Box's own choice is checked too"
        );
        assert_eq!(
            resolve(&a_box(LinkChoice::Workstation(THEIRS)), &[], &all),
            None,
            "nor does my Box resolve to theirs"
        );
    }

    #[test]
    fn a_removed_workstation_reads_as_dont_link() {
        let facts = a_box(LinkChoice::Automatic);
        let removed = WorkstationId(99);
        let everything = rule(RuleScope::EverythingElse, "", Some(BUSINESS));

        let rule_set_null = [rule(RuleScope::Owner, "moyn-dev", None), everything.clone()];
        assert_eq!(resolve(&facts, &rule_set_null, &workstations()), None);

        let rule_naming_gone = [rule(RuleScope::Owner, "moyn-dev", Some(removed)), everything];
        assert_eq!(resolve(&facts, &rule_naming_gone, &workstations()), None);

        assert_eq!(
            LinkChoice::of(StoredLinkChoice::Workstation, None),
            LinkChoice::DontLink
        );
        assert_eq!(
            resolve(&a_box(LinkChoice::Workstation(removed)), &[], &workstations()),
            None
        );
    }

    #[test]
    fn a_renamed_repository_matches_by_id() {
        let by_id = Rule {
            repository_id: Some(42),
            ..rule(RuleScope::Repository, "moyn-dev/old-name", Some(BUSINESS))
        };
        let other_id = Rule {
            repository_id: Some(7),
            ..rule(RuleScope::Repository, "moyn-dev/kitchen", Some(PRIVATE))
        };
        let all = workstations();

        assert_eq!(
            resolve(&a_box(LinkChoice::Automatic), std::slice::from_ref(&by_id), &all),
            Some(BUSINESS)
        );
        assert_eq!(
            resolve(&a_box(LinkChoice::Automatic), &[other_id], &all),
            None,
            "a name that another repository has now does not match"
        );
        let without_id = BoxFacts {
            repository_id: None,
            ..a_box(LinkChoice::Automatic)
        };
        assert_eq!(
            resolve(
                &without_id,
                &[rule(RuleScope::Repository, "moyn-dev/kitchen", Some(PRIVATE))],
                &all
            ),
            Some(PRIVATE),
            "a Box without an id matches by name, without case"
        );
        assert_eq!(resolve(&without_id, &[by_id], &all), None);
    }

    #[test]
    fn choices_and_ids_read_back_as_written() {
        for choice in [
            LinkChoice::Automatic,
            LinkChoice::DontLink,
            LinkChoice::Workstation(BUSINESS),
        ] {
            let (stored, id) = choice.columns();
            assert_eq!(LinkChoice::of(stored, id), choice);
        }
        assert_eq!("W-10".parse(), Ok(BUSINESS));
        assert_eq!("w-10".parse(), Ok(BUSINESS));
        assert_eq!("10".parse::<WorkstationId>(), Err(()));
        assert_eq!(BUSINESS.to_string(), "W-10");
        assert_eq!(serde_json::to_value(StoredLinkChoice::DontLink).unwrap(), "none");
    }

    #[test]
    fn each_access_is_t3s_word_with_its_scopes() {
        for access in Access::ALL {
            assert_eq!(serde_json::to_value(access).unwrap(), access.as_flag());
        }
        assert_eq!(Access::default(), Access::Auto);
        assert_eq!(Access::ReadOnly.scopes(), [READ]);
        assert_eq!(Access::AutoAcceptEdits.scopes(), Access::Auto.scopes());
        assert_eq!(Access::ApprovalRequired.scopes(), [READ, OPERATE]);
        assert_eq!(
            Access::FullAccess.scopes(),
            [READ, OPERATE, "settings:write", "source-control:write"]
        );
    }
}
