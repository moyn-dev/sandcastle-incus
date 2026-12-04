use laravel::model::model;
use laravel::time::Timestamp;

/// A credential `sc` holds to act for a person in the Kitchen. Only the SHA-256 of the token is
/// stored; the plaintext is shown once, to the CLI that signed in.
#[model]
pub struct CliToken {
    pub id: u64,
    pub user_id: u64,
    /// What the CLI called itself, such as `sc on laptop`.
    pub name: String,
    pub token_hash: String,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// A CLI sign-in waiting for a person to approve it in their browser.
#[model]
pub struct CliSignIn {
    pub id: u64,
    /// What the person compares between their terminal and the page, such as `BCDF-GHJK`.
    pub user_code: String,
    pub secret_hash: String,
    pub name: String,
    /// The token the CLI presented when it started: the sign-in renews that token.
    pub cli_token_id: Option<u64>,
    /// Who approved it.
    pub user_id: Option<u64>,
    pub approved_at: Option<Timestamp>,
    pub expires_at: Timestamp,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInState {
    Pending,
    /// Approved by this user, waiting for the CLI to collect its token.
    Approved(u64),
    Expired,
}

impl SignInState {
    pub fn word(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved(_) => "approved",
            Self::Expired => "expired",
        }
    }
}

impl CliSignIn {
    /// Approval shortens `expires_at` to the time the CLI has to collect its token, so a sign-in
    /// nobody collects ends as one nobody approved.
    pub fn state(&self) -> SignInState {
        if Timestamp::from(laravel::now()) >= self.expires_at {
            return SignInState::Expired;
        }
        match (self.approved_at, self.user_id) {
            (Some(_), Some(user_id)) => SignInState::Approved(user_id),
            _ => SignInState::Pending,
        }
    }
}
