use laravel::model::model;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

/// A person's T3 hub (#445): the one Box of theirs whose T3 the Kitchen links their other Boxes
/// into, so the hub's agents can work on all of them. The links are the hub's T3's own state and
/// are read from it (`actions::t3_hub`); this row is only the person's choice.
#[model(table = "t3_hubs")]
pub struct T3Hub {
    pub id: u64,
    pub user_id: u64,
    /// The hub's `BoxRecord`. The row goes with the record.
    pub box_id: u64,
    /// Whether a Launch links its Box into the hub when the Launch does not say.
    #[default]
    pub auto_link: bool,
    #[default]
    pub access: HubAccess,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// What the hub's agents may do on a linked Box: T3's `--access` of `t3 environment link`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum HubAccess {
    ReadOnly,
    ApprovalRequired,
    #[default]
    AutoAcceptEdits,
    FullAccess,
}

impl HubAccess {
    /// In the order the page offers them, the recommended one first.
    pub const ALL: [Self; 4] = [
        Self::AutoAcceptEdits,
        Self::ReadOnly,
        Self::ApprovalRequired,
        Self::FullAccess,
    ];

    /// T3's word for it (T3 0.1.13).
    pub fn as_flag(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ApprovalRequired => "approval-required",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::FullAccess => "full-access",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HubAccess;

    #[test]
    fn each_access_is_t3s_word() {
        let flags: Vec<&str> = HubAccess::ALL.iter().map(|access| access.as_flag()).collect();
        assert_eq!(
            flags,
            ["auto-accept-edits", "read-only", "approval-required", "full-access"]
        );
        assert_eq!(HubAccess::default(), HubAccess::AutoAcceptEdits);
        assert_eq!(
            serde_json::to_value(HubAccess::AutoAcceptEdits).unwrap(),
            "auto_accept_edits"
        );
    }
}
