use laravel::config::Section;

/// Reading X posts and web pages for a Link preview (#613, ADR-0008). The key a Kitchen admin saved on
/// `/admin/x-key` wins over `KITCHEN_X_BEARER_TOKEN` (ADR-0010); read it with
/// `actions::links::x_key`, never from here.
#[derive(Clone, Section)]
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

    /// The pages the Kitchen may fetch for article previews in one UTC day, across everyone.
    #[env("KITCHEN_DAILY_PAGE_FETCHES", default = 500)]
    pub daily_page_fetches: u64,

    /// Addresses a page fetch never connects to, comma-separated: the Incus host's and the
    /// Kitchen's own public ones, which `sc-adm kitchen deploy` writes.
    #[env("KITCHEN_FETCH_DENY")]
    pub fetch_deny: Option<String>,
}

impl std::fmt::Debug for Links {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Links")
            .field("x_bearer_token", &self.x_bearer_token.as_ref().map(|_| "[set]"))
            .field("x_api_url", &self.x_api_url)
            .field("model", &self.model)
            .field("daily_post_reads", &self.daily_post_reads)
            .field("daily_page_fetches", &self.daily_page_fetches)
            .field("fetch_deny", &self.fetch_deny)
            .finish()
    }
}
