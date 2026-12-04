use laravel::config::Section;

/// Where the Kitchen writes the summary of a deleted Box's sessions, and the model that writes
/// it. `sc-adm kitchen deploy --brain-url ..` writes these settings. Summaries are on only when
/// the brain's URL and token and the model's URL and key are all set.
#[derive(Debug, Clone, Section)]
pub struct Brain {
    /// The brain's base URL. The Kitchen speaks MCP to `<url>/mcp`.
    #[env("KITCHEN_BRAIN_URL")]
    pub url: Option<String>,

    #[env("KITCHEN_BRAIN_TOKEN")]
    pub token: Option<String>,

    /// Where a person reads a page of the brain: the page's slug is appended. Unset, the archive
    /// shows the slug without a link.
    #[env("KITCHEN_BRAIN_PAGE_URL")]
    pub page_url: Option<String>,

    /// The model provider's base URL. The Kitchen posts Anthropic's Messages API to
    /// `<url>/v1/messages`.
    #[env("KITCHEN_SUMMARY_MODEL_URL")]
    pub model_url: Option<String>,

    #[env("KITCHEN_SUMMARY_MODEL_KEY")]
    pub model_key: Option<String>,

    #[env("KITCHEN_SUMMARY_MODEL", default = "claude-sonnet-5-5")]
    pub model: String,
}
