use laravel::config::Section;

/// How the Kitchen reaches GitHub, and who may sign in. The GitHub App's client ID and secret
/// are the framework's `GITHUB_CLIENT_ID` and `GITHUB_CLIENT_SECRET`, and `GITHUB_URL` is its
/// web address.
#[derive(Debug, Clone, Section)]
pub struct GitHub {
    /// The Launch Project's GitHub organization. Only its active members may sign in.
    #[env("KITCHEN_GITHUB_ORG")]
    pub org: Option<String>,

    /// GitHub's API address. Without it, the address follows `GITHUB_URL` as the framework's
    /// GitHub sign-in does: `https://api.github.com`, or `<GITHUB_URL>/api/v3`.
    #[env("KITCHEN_GITHUB_API_URL")]
    pub api_url: Option<String>,

    /// The GitHub logins of the Kitchen admins.
    #[env("KITCHEN_ADMINS", separator = ",")]
    pub admins: Vec<String>,

    /// Turns on simulated GitHub: `/auth/simulate` signs a caller in with this shared token,
    /// and every GitHub question is answered from the simulated person. For tests and the e2e
    /// only.
    #[env("KITCHEN_SIMULATE_GITHUB_TOKEN")]
    pub simulate_token: Option<String>,

    /// Milliseconds each simulated GitHub answer waits before it is given, and the log line
    /// `simulated GitHub answers` for each, so a measurement can stand in a slow or a silent
    /// GitHub and count the questions (#567). Read only in simulated mode.
    #[env("KITCHEN_SIMULATE_GITHUB_DELAY_MS")]
    pub simulate_delay_ms: Option<u64>,
}
