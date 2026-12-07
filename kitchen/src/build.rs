//! What this binary was built from. The release build sets both variables, see `scripts/kitchen-build.sh`.

pub const VERSION: &str = match option_env!("KITCHEN_VERSION") {
    Some(version) => version,
    None => "dev",
};

pub const COMMIT: &str = match option_env!("KITCHEN_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};
