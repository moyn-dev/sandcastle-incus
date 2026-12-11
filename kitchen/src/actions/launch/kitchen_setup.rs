use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use super::toml_1_0::first_toml_1_1;

/// A repository's `kitchen-setup.toml`, read in full and checked as `images/box/kitchen.py`
/// checks it on the Box. The two readers refuse the same files with the same words:
/// `tests/kitchen_setup.rs` runs both over `tests/fixtures/kitchen-setup/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KitchenSetup {
    pub features: Features,
    /// `[setup] apt`: Debian packages the Box installs.
    pub apt: Vec<String>,
    /// `[secrets.NAME]`, by name.
    pub secrets: Vec<SecretAsk>,
    /// `[github] repositories`: what the Box's token is asked to reach besides its own repository.
    pub siblings: Siblings,
}

/// The most sibling repositories one file may name. A renewal asks GitHub twice per name.
pub const MAX_SIBLINGS: usize = 16;

/// A repository name without its owner: `[A-Za-z0-9._-]{1,100}`, not `.` or `..`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SiblingName(String);

impl SiblingName {
    fn parse(name: &str) -> Option<Self> {
        let valid = (1..=100).contains(&name.len())
            && name != "."
            && name != ".."
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));

        valid.then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SiblingName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<SiblingName> for String {
    fn from(name: SiblingName) -> Self {
        name.0
    }
}

impl TryFrom<String> for SiblingName {
    type Error = InvalidSiblings;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::parse(&name).ok_or(InvalidSiblings::NotAName)
    }
}

/// The sibling repositories a `kitchen-setup.toml` asks a Box's token to reach, by name, in the
/// file's order: at most `MAX_SIBLINGS`, no two equal in ASCII lower case.
///
/// It is what a file asks for and never what anyone may do. Who gets which of them is asked of
/// GitHub at every mint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Siblings(Vec<SiblingName>);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidSiblings {
    #[error("not a repository name without its owner")]
    NotAName,
    #[error("{0} is named twice")]
    Twice(String),
    #[error("{0} names; at most {MAX_SIBLINGS} are allowed")]
    TooMany(usize),
}

impl Siblings {
    /// The one way to a `Siblings`, for a file's list and for a Box's record alike.
    pub fn of<Name: AsRef<str>>(names: &[Name]) -> Result<Self, InvalidSiblings> {
        let names = names
            .iter()
            .map(|name| SiblingName::parse(name.as_ref()))
            .collect::<Option<Vec<_>>>()
            .ok_or(InvalidSiblings::NotAName)?;
        let mut seen = HashSet::new();
        if let Some(again) = names.iter().find(|name| !seen.insert(name.0.to_ascii_lowercase())) {
            return Err(InvalidSiblings::Twice(again.0.clone()));
        }
        if names.len() > MAX_SIBLINGS {
            return Err(InvalidSiblings::TooMany(names.len()));
        }

        Ok(Self(names))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &SiblingName> {
        self.0.iter()
    }

    /// These names split by whether `other` names them too, in ASCII lower case: the ones it
    /// names, as this list wrote them and in its order, and the ones it does not.
    pub fn also_in(&self, other: &Self) -> (Self, Vec<SiblingName>) {
        let theirs: HashSet<String> = other.iter().map(|name| name.0.to_ascii_lowercase()).collect();
        let (both, alone) = self
            .0
            .iter()
            .cloned()
            .partition(|name| theirs.contains(&name.0.to_ascii_lowercase()));

        (Self(both), alone)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Features {
    /// `security.nesting` on the Box.
    pub nesting: Option<Need>,
    /// VMs on the Box: `/dev/kvm`, vsock and vhost-net.
    pub kvm: Option<Need>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Required,
    Optional,
}

impl Need {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
        }
    }
}

/// A secret the repository asks for. It names no value and no store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretAsk {
    pub name: SecretName,
    /// One line, with nothing that moves a cursor.
    pub description: String,
    pub required: bool,
}

/// A shell variable name that is not one of the Kitchen's own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(into = "String")]
pub struct SecretName(String);

/// What a Launch hands every Box itself. A repository that asks for one is refused, so its
/// secrets can never stand in for the Kitchen's.
const RESERVED: &[&str] = &[
    "PROXY_API_KEY",
    "GH_TOKEN",
    "GH_TOKEN_EXPIRES_AT",
    "OP_SERVICE_ACCOUNT_TOKEN",
    "GH_HOST",
    "GH_ENTERPRISE_TOKEN",
    "GH_GIT_NAME",
    "GH_GIT_EMAIL",
];
const RESERVED_PREFIXES: &[&str] = &["GH_REFRESH_", "GH_RENEWAL_"];

impl SecretName {
    pub fn parse(name: &str) -> Result<Self, InvalidKitchenSetup> {
        let mut chars = name.chars();
        let valid = chars.next().is_some_and(|c| c.is_ascii_uppercase() || c == '_')
            && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !valid {
            return refuse(format!(
                "[secrets] {name} is not a variable name: upper case letters, digits and _"
            ));
        }
        if RESERVED.contains(&name) || RESERVED_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
            return refuse(format!(
                "[secrets] {name} is the Kitchen's own; a repository may not ask for it"
            ));
        }

        Ok(Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SecretName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<SecretName> for String {
    fn from(name: SecretName) -> Self {
        name.0
    }
}

/// Why a `kitchen-setup.toml` is refused, in `kitchen.py`'s words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("kitchen-setup.toml: {0}")]
pub struct InvalidKitchenSetup(String);

impl InvalidKitchenSetup {
    pub fn reason(&self) -> &str {
        &self.0
    }
}

const TOP: &[&str] = &["features", "setup", "secrets", "github"];
const FEATURES: &[&str] = &["nesting", "kvm"];

impl KitchenSetup {
    pub fn parse(text: &str) -> Result<Self, InvalidKitchenSetup> {
        // Python's tomllib refuses a byte order mark, and the Box reads the file with it.
        if text.starts_with('\u{feff}') {
            return refuse("not TOML: the file starts with a byte order mark");
        }
        let file: Table =
            toml::from_str(text).map_err(|error| InvalidKitchenSetup(format!("not TOML: {}", error.message())))?;
        if let Some(found) = first_toml_1_1(text) {
            return refuse(format!(
                "TOML 1.0 is required: line {} has {}, which only TOML 1.1 allows",
                found.line, found.what
            ));
        }
        if file.contains_key("env") {
            return refuse(
                "[env] is gone: the box keeps the secrets in ~/.kitchen-setup/env, outside the clone; read them from there",
            );
        }
        only(&file, TOP, "kitchen-setup.toml")?;

        Ok(Self {
            features: features(file.get("features"))?,
            apt: apt(file.get("setup"))?,
            secrets: secrets(file.get("secrets"))?,
            siblings: siblings(file.get("github"))?,
        })
    }
}

fn features(table: Option<&Value>) -> Result<Features, InvalidKitchenSetup> {
    let mut features = Features::default();
    let Some(table) = table else {
        return Ok(features);
    };
    let table = table_of(table, "[features]")?;
    only(table, FEATURES, "[features]")?;
    for (name, need) in table {
        let need = match need.as_str() {
            Some("required") => Need::Required,
            Some("optional") => Need::Optional,
            _ => {
                return refuse(format!(
                    "[features] {name} must be \"required\" or \"optional\", got {}",
                    shown(need)
                ));
            }
        };
        match name.as_str() {
            "nesting" => features.nesting = Some(need),
            _ => features.kvm = Some(need),
        }
    }

    Ok(features)
}

fn apt(setup: Option<&Value>) -> Result<Vec<String>, InvalidKitchenSetup> {
    let Some(setup) = setup else {
        return Ok(Vec::new());
    };
    let setup = table_of(setup, "[setup]")?;
    if setup.contains_key("run") {
        return refuse(
            "[setup] run is gone: the box runs the repo's mise task setup after mise install, so name the script there",
        );
    }
    only(setup, &["apt"], "[setup]")?;
    let Some(packages) = setup.get("apt") else {
        return Ok(Vec::new());
    };

    packages
        .as_array()
        .and_then(|list| {
            list.iter()
                .map(|package| package.as_str().filter(|name| is_package(name)).map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| {
            InvalidKitchenSetup(format!(
                "[setup] apt must be a list of Debian package names, got {}",
                shown(packages)
            ))
        })
}

fn secrets(table: Option<&Value>) -> Result<Vec<SecretAsk>, InvalidKitchenSetup> {
    let Some(table) = table else {
        return Ok(Vec::new());
    };
    let mut secrets = Vec::new();
    for (name, ask) in table_of(table, "[secrets]")? {
        let name = SecretName::parse(name)?;
        let Some(ask) = ask.as_table() else {
            return refuse(format!(
                "[secrets.{name}] must be a table with description and required"
            ));
        };
        only(ask, &["description", "required"], &format!("[secrets.{name}]"))?;
        let Some(description) = ask
            .get("description")
            .and_then(Value::as_str)
            .filter(|text| !text.trim_matches(is_python_space).is_empty())
        else {
            return refuse(format!("[secrets.{name}] needs description = \"…\""));
        };
        let Some(required) = ask.get("required").and_then(Value::as_bool) else {
            return refuse(format!("[secrets.{name}] needs required = true or false"));
        };
        secrets.push(SecretAsk {
            name,
            description: one_line(description),
            required,
        });
    }

    Ok(secrets)
}

fn siblings(github: Option<&Value>) -> Result<Siblings, InvalidKitchenSetup> {
    let Some(github) = github else {
        return Ok(Siblings::default());
    };
    let github = table_of(github, "[github]")?;
    only(github, &["repositories"], "[github]")?;
    let Some(listed) = github.get("repositories") else {
        return Ok(Siblings::default());
    };
    let no_names = || {
        InvalidKitchenSetup(format!(
            "[github] repositories must be a list of repository names in the Kitchen's organization, without the \
             owner, got {}",
            shown(listed)
        ))
    };
    let names = listed
        .as_array()
        .and_then(|list| list.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .ok_or_else(no_names)?;

    Siblings::of(&names).map_err(|invalid| match invalid {
        InvalidSiblings::NotAName => no_names(),
        InvalidSiblings::Twice(name) => InvalidKitchenSetup(format!("[github] repositories names {name} twice")),
        InvalidSiblings::TooMany(count) => InvalidKitchenSetup(format!(
            "[github] repositories has {count} names; at most {MAX_SIBLINGS} are allowed"
        )),
    })
}

fn refuse<T>(reason: impl Into<String>) -> Result<T, InvalidKitchenSetup> {
    Err(InvalidKitchenSetup(reason.into()))
}

fn only(table: &Table, known: &[&str], place: &str) -> Result<(), InvalidKitchenSetup> {
    let mut extra: Vec<&str> = table
        .keys()
        .map(String::as_str)
        .filter(|key| !known.contains(key))
        .collect();
    if extra.is_empty() {
        return Ok(());
    }
    extra.sort_unstable();

    refuse(format!(
        "{place} has {}; it knows only {}",
        extra.join(", "),
        known.join(", ")
    ))
}

fn table_of<'a>(value: &'a Value, place: &str) -> Result<&'a Table, InvalidKitchenSetup> {
    value
        .as_table()
        .ok_or_else(|| InvalidKitchenSetup(format!("{place} must be a table")))
}

/// A value as `kitchen.py` names it in a refusal, close to Python's `repr`.
fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => python_repr(text),
        Value::Integer(number) => number.to_string(),
        Value::Float(number) => number.to_string(),
        Value::Boolean(true) => "True".to_owned(),
        Value::Boolean(false) => "False".to_owned(),
        Value::Datetime(datetime) => datetime.to_string(),
        Value::Array(list) => format!("[{}]", list.iter().map(shown).collect::<Vec<_>>().join(", ")),
        Value::Table(_) => "a table".to_owned(),
    }
}

/// A string as Python's `repr` writes it, for ASCII: the quote Python picks, and its escapes for a
/// backslash and control characters. A refusal that names a value is one line in both readers.
fn python_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut repr = String::from(quote);
    for c in text.chars() {
        match c {
            '\\' => repr.push_str("\\\\"),
            '\n' => repr.push_str("\\n"),
            '\r' => repr.push_str("\\r"),
            '\t' => repr.push_str("\\t"),
            c if c == quote => {
                repr.push('\\');
                repr.push(c);
            }
            c if c.is_ascii_control() => repr.push_str(&format!("\\x{:02x}", u32::from(c))),
            c => repr.push(c),
        }
    }
    repr.push(quote);

    repr
}

/// `[a-z0-9][a-z0-9.+-]*`, as `kitchen.py` checks a package name.
fn is_package(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '+' | '-'))
}

/// Whitespace as Python's `str.strip` sees it, which counts U+001C to U+001F too.
fn is_python_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// What Python's `str.isprintable` refuses, close enough for a description: control and format
/// characters, and every space but the plain one.
fn is_unprintable(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && c != ' ')
        || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// A description fit for one line of a page or a log, as `kitchen.py secrets` prints it.
fn one_line(text: &str) -> String {
    let printable: String = text.chars().map(|c| if is_unprintable(c) { ' ' } else { c }).collect();

    printable.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a Machine gets from its host at creation: `sc create --nesting --kvm --vsock`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostAccess {
    pub nesting: bool,
    pub kvm: bool,
    pub vsock: bool,
}

impl Features {
    /// The creations to try, in order. The first asks for everything; the second, when there is
    /// one, drops what the repository does not require, for a host that cannot give it.
    ///
    /// Every Box asks for `/dev/kvm`, as kitchen-setup's did: the pinned tools use it. Only
    /// `kvm = "required"` makes its absence stop the Launch.
    pub fn host_access(&self) -> Vec<HostAccess> {
        let wanted = HostAccess {
            nesting: self.nesting.is_some(),
            kvm: true,
            vsock: self.kvm.is_some(),
        };
        let required = HostAccess {
            nesting: self.nesting == Some(Need::Required),
            kvm: self.kvm == Some(Need::Required),
            vsock: self.kvm.is_some(),
        };

        if wanted == required {
            vec![wanted]
        } else {
            vec![wanted, required]
        }
    }
}
