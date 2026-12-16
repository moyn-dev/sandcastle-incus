use std::fmt;
use std::str::FromStr;

use laravel::config::Section;
use serde::Serialize;

/// Which GitHub token a Launch hands a Box. `sc-adm kitchen deploy --box-token` writes it.
#[derive(Debug, Clone, Section)]
pub struct BoxTokens {
    /// `app` or `launcher`. Any other value stops the Kitchen at start.
    #[env("KITCHEN_BOX_TOKEN", default = BoxTokenMode::App)]
    pub mode: BoxTokenMode,
}

/// `App`: the Kitchen's GitHub App installation token for the Box's repository (#296).
/// `Launcher`: the launcher's own GitHub user token, renewed from the grant the Kitchen keeps
/// (#409). A Box never gets the refresh token.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BoxTokenMode {
    #[default]
    App,
    Launcher,
}

impl BoxTokenMode {
    /// The mode this Kitchen runs in.
    pub fn now() -> Self {
        laravel::config().section::<BoxTokens>().mode
    }

    pub fn is_app(&self) -> bool {
        *self == Self::App
    }
}

impl FromStr for BoxTokenMode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "app" => Ok(Self::App),
            "launcher" => Ok(Self::Launcher),
            _ => Err("it is `app` or `launcher`"),
        }
    }
}

impl fmt::Display for BoxTokenMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::App => "app",
            Self::Launcher => "launcher",
        })
    }
}
