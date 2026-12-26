use laravel::config::Section;

/// Keep this (#613, ADR-0008 decision 25): the `git` the Kitchen runs on a Link Box's bundle.
/// `sc-adm kitchen deploy` and `sc-adm update` install the `git` package on the Kitchen's
/// Machine; tests run a stand-in, as `KITCHEN_OP_BIN` does for `op`.
#[derive(Clone, Debug, Section)]
pub struct Keep {
    #[env("KITCHEN_GIT_BIN", default = "/usr/bin/git")]
    pub git_bin: String,
}
