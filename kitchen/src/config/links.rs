use laravel::config::Section;

/// Reading X posts and web pages for a Link preview (#613, ADR-0008). Without `KITCHEN_X_BEARER_TOKEN` the
/// Kitchen refuses X links and says why.
#[derive(Debug, Clone, Section)]
pub struct Links {
    /// X's app-only key (bearer token). The Kitchen sends it to X's API alone.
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

    /// The pages the Kitchen may fetch for article previews in one UTC day, across everyone.
    #[env("KITCHEN_DAILY_PAGE_FETCHES", default = 500)]
    pub daily_page_fetches: u64,

    /// Addresses a page fetch never connects to, comma-separated: the Incus host's and the
    /// Kitchen's own public ones, which `sc-adm kitchen deploy` writes.
    #[env("KITCHEN_FETCH_DENY")]
    pub fetch_deny: Option<String>,
}

impl Links {
    pub fn x_key(&self) -> Option<&str> {
        self.x_bearer_token.as_deref().filter(|key| !key.trim().is_empty())
    }
}
