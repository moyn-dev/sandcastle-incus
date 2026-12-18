use std::fmt;
use std::str::FromStr;

use laravel::config::Section;
use serde::Serialize;

/// Who the Kitchen lets in. `sc-adm kitchen deploy --admission` writes it.
#[derive(Debug, Clone, Section)]
pub struct Admissions {
    /// `organization` or `network`. Any other value stops the Kitchen at start.
    #[env("KITCHEN_ADMISSION", default = Admission::Organization)]
    pub mode: Admission,
}

/// `Organization`: only active members of `KITCHEN_GITHUB_ORG` sign in, and only its
/// repositories launch. `Network`: everyone who reaches the Kitchen signs in with any GitHub
/// account, and GitHub decides each repository (#407, ADR-0004). The deploy keeps a `Network`
/// Kitchen off the public internet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Admission {
    #[default]
    Organization,
    Network,
}

impl Admission {
    /// The admission this Kitchen runs with.
    pub fn now() -> Self {
        laravel::config().section::<Admissions>().mode
    }

    pub fn is_organization(&self) -> bool {
        *self == Self::Organization
    }
}

impl FromStr for Admission {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "organization" => Ok(Self::Organization),
            "network" => Ok(Self::Network),
            _ => Err("it is `organization` or `network`"),
        }
    }
}

impl fmt::Display for Admission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Organization => "organization",
            Self::Network => "network",
        })
    }
}
