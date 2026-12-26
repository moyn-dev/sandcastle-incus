use std::fmt;

use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::actions::workstations::{self, Access, RuleScope, WorkstationId};

/// A machine with T3 that a person registered with the Kitchen (ADR-0009). Its service asks the
/// Kitchen which Boxes belong to it and links them itself. Only the SHA-256 of its key is kept.
#[model]
pub struct Workstation {
    pub id: u64,
    pub user_id: u64,
    pub name: String,
    #[serde(skip)]
    pub key_hash: SecretHash,
    #[default]
    pub access: Access,
    /// The machine's own word at sign-up: a label, never trusted.
    pub hostname: String,
    pub t3_version: String,
    pub source_ip: String,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
    /// The SHA-256 of the Workstation's MCP token (decision 2), which only the person makes, in
    /// Settings. `None` when there is none.
    #[serde(skip)]
    pub mcp_token_hash: Option<SecretHash>,
    pub mcp_token_created_at: Option<Timestamp>,
    pub mcp_token_last_used_at: Option<Timestamp>,
    /// Whether the MCP access may launch Boxes (decision 19).
    #[default]
    pub mcp_launch: bool,
    /// How many of its Boxes may run or launch at once before its MCP access launches no more.
    #[default]
    pub box_limit: i64,
    /// Written first by each MCP launch, so that launches at once take turns.
    #[default]
    #[serde(skip)]
    pub launch_seq: i64,
}

/// A Workstation sign-up waiting for its person to type the user code (decision 3).
#[model]
pub struct WorkstationSignUp {
    pub id: u64,
    pub user_code: String,
    #[serde(skip)]
    pub secret_hash: SecretHash,
    pub hostname: String,
    pub t3_version: String,
    pub source_ip: String,
    /// Who approved it, with the name and access they chose.
    pub user_id: Option<u64>,
    pub name: Option<String>,
    pub access: Option<Access>,
    pub approved_at: Option<Timestamp>,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
}

/// One of a person's rules (decision 6). `workstation_id` `None` is Don't link, also after the
/// Workstation it named was removed.
#[model]
pub struct WorkstationRule {
    pub id: u64,
    pub user_id: u64,
    pub scope: RuleScope,
    /// Lower case: `owner/repo`, `owner`, or empty.
    pub subject: String,
    /// GitHub's id of a repository rule's repository, resolved when the rule was saved.
    pub repository_id: Option<u64>,
    pub workstation_id: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// One pairing code handed to a Workstation for a Box, and what became of it (decisions 10-12).
/// Never replaced: each code leaves its own row.
#[model]
pub struct WorkstationLink {
    pub id: u64,
    /// `None` once the Workstation was removed; `was_workstation` keeps which it was.
    pub workstation_id: Option<u64>,
    pub was_workstation: u64,
    pub user_id: u64,
    pub box_id: u64,
    /// T3's id of the pairing on the Box.
    pub pairing_id: String,
    /// The code's scopes, space-separated.
    pub scopes: String,
    /// The pairing's `createdAt` and `expiresAt`, in the Box's own clock.
    pub window_start: Timestamp,
    pub window_end: Timestamp,
    /// The sessions the window held, recorded when it closed.
    pub session_ids: Option<String>,
    pub recorded_at: Option<Timestamp>,
    /// What the Workstation last reported (decision 11), for display only.
    pub link_until: Option<Timestamp>,
    pub last_result: Option<String>,
    pub last_message: Option<String>,
    pub reported_at: Option<Timestamp>,
    pub created_at: Timestamp,
}

impl Workstation {
    pub fn workstation_id(&self) -> WorkstationId {
        WorkstationId(self.id)
    }

    pub fn registered(&self) -> workstations::Registered {
        workstations::Registered {
            id: self.workstation_id(),
            user_id: self.user_id,
        }
    }
}

impl WorkstationRule {
    pub fn rule(&self) -> workstations::Rule {
        workstations::Rule {
            user_id: self.user_id,
            scope: self.scope,
            subject: self.subject.clone(),
            repository_id: self.repository_id,
            workstation: self.workstation_id.map(WorkstationId),
        }
    }
}

/// The SHA-256 hex of a Workstation key or a sign-up's polling secret. Its `Debug` prints a
/// placeholder, so a row in an error or a log line gives nothing to look a secret up by.
#[derive(Clone, PartialEq, Eq, Newtype)]
pub struct SecretHash(pub String);

impl fmt::Debug for SecretHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretHash([hidden])")
    }
}

#[cfg(test)]
mod tests {
    use super::SecretHash;

    #[test]
    fn a_hash_is_never_printed() {
        let hash = SecretHash("4f2a9c".to_owned());
        assert_eq!(format!("{hash:?}"), "SecretHash([hidden])");
    }
}
