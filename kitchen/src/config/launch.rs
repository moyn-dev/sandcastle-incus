use laravel::config::Section;

/// How the Kitchen launches a Box. `sc-adm kitchen deploy` writes these settings.
#[derive(Debug, Clone, Section)]
pub struct Launch {
    /// The `sc` binary. Sandcastle is reached only by running it.
    #[env("KITCHEN_SC_BIN", default = "/usr/local/bin/sc")]
    pub sc_bin: String,

    /// The Launch Project as `sc` addresses it, a Sandcastle Path such as `/install/tenant/boxes`.
    #[env("KITCHEN_LAUNCH_PROJECT")]
    pub project: Option<String>,

    /// The image alias a Box is created from, in the Launch Project.
    #[env("KITCHEN_BOX_IMAGE", default = "kitchen-box-latest")]
    pub box_image: String,

    /// Whether the Kitchen bakes Repository images and Launches start from them (#395).
    #[env("KITCHEN_REPOSITORY_IMAGES", default = true)]
    pub repository_images: bool,

    /// The model proxy's base URL for the agent tools on a Box. Unset: no proxy, and the agents
    /// sign in on their own.
    #[env("KITCHEN_PROXY_URL")]
    pub proxy_url: Option<String>,

    /// The key for the model proxy. Needed when `KITCHEN_PROXY_URL` is set.
    #[env("KITCHEN_PROXY_API_KEY")]
    pub proxy_api_key: Option<String>,

    /// The model proxy key of the Boxes for a link (#613), with a spending limit of its own at the
    /// proxy. Never the Kitchen-wide one: a stranger's text drives those Boxes. Without it no link
    /// launches.
    #[env("KITCHEN_LINK_PROXY_API_KEY")]
    pub link_proxy_api_key: Option<String>,

    /// The model of a Link Box's first thread (#613), as `launch_box` takes one: a Claude model, a
    /// `gpt-…` model for Codex, or `provider/model`. Empty is the default. The summary model is
    /// `KITCHEN_LINK_MODEL`, apart from this one.
    #[env("KITCHEN_LINK_BOX_MODEL", default = "claude-opus-5-5")]
    pub link_box_model: String,

    /// The account of `ghcr_pull_token`, Docker's user name for ghcr.io.
    #[env("KITCHEN_GHCR_PULL_USER")]
    pub ghcr_pull_user: Option<String>,

    /// A classic GitHub token whose only scope is read:packages. Every Box pulls from ghcr.io with
    /// it: GHCR refuses the App's installation token for an organization's private images (#381).
    #[env("KITCHEN_GHCR_PULL_TOKEN")]
    pub ghcr_pull_token: Option<String>,

    /// Boxes clone from bare mirrors on the Launch Project's `/workspace` volume, which every Box
    /// of the Launch Project can read (docs/adr/0040-git-cache-on-the-workspace-volume.md).
    #[env("KITCHEN_GIT_CACHE", default = true)]
    pub git_cache: bool,

    /// The tool bundle mode (#472): where the signed tool bundles are, a directory as
    /// `scripts/box-tools.sh publish --store file:///<dir>` fills it. Unset, the default: no Launch
    /// uses a bundle, and every Box gets its tools from `box.sh`'s mise step as before. Set, with
    /// the two below, every Launch installs the release's bundle on the Box in its place.
    #[env("KITCHEN_TOOL_BUNDLE_STORE")]
    pub tool_bundle_store: Option<String>,

    /// The Kitchen release whose bundle a Launch installs, such as `v0.60.0`.
    #[env("KITCHEN_TOOL_BUNDLE_RELEASE")]
    pub tool_bundle_release: Option<String>,

    /// The `ssh-keygen` allowed signers file that names the key a bundle's manifest is signed with.
    #[env("KITCHEN_TOOL_BUNDLE_ALLOWED_SIGNERS")]
    pub tool_bundle_allowed_signers: Option<String>,

    /// Where the Kitchen keeps the bundles it checked. Unset: `storage/app/tool-bundles`.
    #[env("KITCHEN_TOOL_BUNDLE_CACHE")]
    pub tool_bundle_cache: Option<String>,
}
