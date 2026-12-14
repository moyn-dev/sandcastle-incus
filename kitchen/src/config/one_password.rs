use std::fmt;

use laravel::config::Section;

/// The Kitchen's 1Password vault, from which a Launch reads the Repository secrets that have no
/// stored value (ADR-0002). `sc-adm kitchen deploy --1password-vault ..` writes the vault and the
/// service account's token, both or neither. 1Password is off unless both are set.
#[derive(Clone, Section)]
pub struct OnePassword {
    #[env("KITCHEN_1PASSWORD_VAULT", default = "")]
    pub vault: String,

    /// The service account's token. It goes to `op` alone (`actions::one_password`).
    #[env("KITCHEN_1PASSWORD_TOKEN", default = "")]
    pub token: String,

    /// The `op` binary, which the deploy installs only when 1Password is on.
    #[env("KITCHEN_OP_BIN", default = "/usr/local/bin/op")]
    pub bin: String,
}

impl fmt::Debug for OnePassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OnePassword")
            .field("vault", &self.vault)
            .field("token", &if self.token.is_empty() { "" } else { "[set]" })
            .field("bin", &self.bin)
            .finish()
    }
}
