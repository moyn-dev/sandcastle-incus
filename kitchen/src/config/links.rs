use laravel::config::Section;

/// Reading X posts for a Link preview (#613, ADR-0008). The key a Kitchen admin saved on
/// `/admin/x-key` wins over `KITCHEN_X_BEARER_TOKEN` (ADR-0009); read it with
/// `actions::links::x_key`, never from here.
#[derive(Debug, Clone, Section)]
pub struct Links {
    /// X's app-only key (bearer token) given at deploy, the fallback when no key is saved on the
    /// page. The Kitchen sends it to X's API alone.
    #[env("KITCHEN_X_BEARER_TOKEN")]
    pub x_bearer_token: Option<String>,

    /// X's API, for a stand-in in tests and e2e.
    #[env("KITCHEN_X_API_URL", default = "https://api.x.com")]
    pub x_api_url: String,

    /// The small model that writes a preview's summary, at the brain's model URL and key.
    #[env("KITCHEN_LINK_MODEL", default = "claude-haiku-5-5")]
    pub model: String,

    /// The posts X may bill the Kitchen for in one UTC day, across everyone.
    #[env("KITCHEN_X_DAILY_POST_READS", default = 2000)]
    pub daily_post_reads: u64,
}
