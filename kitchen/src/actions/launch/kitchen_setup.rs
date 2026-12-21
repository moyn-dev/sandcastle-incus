use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use super::toml_1_0::first_toml_1_1;
use crate::actions::github::Repository;
use crate::actions::github_app::GrantPermissions;
use crate::actions::kitchen_py::python_repr;

/// A repository's `kitchen-setup.toml`, read in full and checked as `images/box/kitchen.py`
/// checks it on the Box. The two readers refuse the same files with the same words, and leave out
/// the same unknown tables and keys with the same warnings: `tests/kitchen_setup.rs` runs both
/// over `tests/fixtures/kitchen-setup/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KitchenSetup {
    pub features: Features,
    /// `[setup] apt`: Debian packages the Box installs.
    pub apt: Vec<String>,
    /// `[secrets.NAME]`, by name.
    pub secrets: Vec<SecretAsk>,
    /// `[github] repositories`: what the Box's token is asked to reach besides its own repository.
    pub siblings: Siblings,
    /// `[github] packages`: whether the Box's token reads the owner's container packages.
    pub packages: Packages,
    pub grants: Vec<Grant>,
    /// `[agents] plugins`: which of the Box's agent plugins (`images/box/plugins.toml`) it has.
    /// `None` without the key: all of them. `Some` of none: none.
    pub plugins: Option<Vec<String>>,
    /// `[image]`: the Dockerfile a fresh Box's software is built from. Only [`KitchenSetup::parse`]
    /// reads it; [`KitchenSetup::parse_branch`] leaves it `None`.
    pub image: Option<ImageConfig>,
}

/// `[image]` of a `kitchen-setup.toml`: a Dockerfile and the build files beside it that its
/// build context holds. Nothing here has been fetched: these are the paths as the file names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageConfig {
    pub dockerfile: RepoPath,
    /// In the file's order, none twice and never the Dockerfile itself, which is always sent.
    pub files: Vec<ContextPath>,
}

/// A file's path from the repository's root: `/`-separated components, none empty, `.`, `..` or
/// `.git`, with no backslash, control character, glob character or `:` in the first component.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RepoPath(String);

/// A build file's path from the Dockerfile's directory, under the same rules as a [`RepoPath`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContextPath(String);

impl RepoPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl ContextPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl ImageConfig {
    pub(super) fn declared(text: &str) -> bool {
        match toml_file(text) {
            Ok(file) => file.contains_key("image"),
            Err(_) => text.lines().any(|line| line.trim_start().starts_with("[image]")),
        }
    }

    /// The Dockerfile's directory from the repository's root, `""` at the root.
    pub fn context(&self) -> &str {
        self.dockerfile
            .0
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory)
    }

    /// Where `file` is in the repository.
    pub fn repository_path(&self, file: &ContextPath) -> RepoPath {
        match self.context() {
            "" => RepoPath(file.0.clone()),
            directory => RepoPath(format!("{directory}/{}", file.0)),
        }
    }

    /// The Dockerfile's path from its own directory.
    pub fn recipe(&self) -> ContextPath {
        let name = self
            .dockerfile
            .0
            .rsplit_once('/')
            .map_or(self.dockerfile.as_str(), |(_, name)| name);

        ContextPath(name.to_owned())
    }

    /// Where Docker looks for the build's ignore rules, in its order: the Dockerfile's own
    /// `<Dockerfile>.dockerignore`, then the context's `.dockerignore`.
    pub fn ignore_files(&self) -> [ContextPath; 2] {
        [
            ContextPath(format!("{}.dockerignore", self.recipe().0)),
            ContextPath(".dockerignore".to_owned()),
        ]
    }

    /// The one shape both readers print for `[image]` (`kitchen.py image`), so the two can be
    /// compared path by path.
    pub fn normalized(&self) -> serde_json::Value {
        serde_json::json!({
            "dockerfile": self.dockerfile.as_str(),
            "context": self.context(),
            "files": self.files.iter().map(|file| serde_json::json!({
                "path": file.as_str(),
                "repository_path": self.repository_path(file).as_str(),
            })).collect::<Vec<_>>(),
        })
    }

    /// `[image]` of the default branch's file, read alone: the file must be TOML 1.0 and `[image]`
    /// valid, and nothing else of the file is read, so no other setup of the default branch comes
    /// with it.
    pub fn parse_default(text: &str) -> Result<ReadImage, InvalidKitchenSetup> {
        let file = toml_file(text)?;
        let (image, left_out) = image(file.get("image"))?;

        Ok(ReadImage { image, left_out })
    }
}

/// What [`ImageConfig::parse_default`] read: the image, when the file asks for one, and the keys of
/// `[image]` it left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadImage {
    pub image: Option<ImageConfig>,
    pub left_out: Vec<LeftOut>,
}

/// What a `kitchen-setup.toml` asks of the Box's token for the owner's container packages (GHCR).
/// Read only: a Box never publishes a package with the Kitchen's token.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Packages {
    /// No `packages` key: `packages: read` when the App's installation has granted it, and a
    /// token without it when not, so a Kitchen whose App lacks it launches every repository.
    #[default]
    Default,
    /// `packages = "read"`: the Launch stops when the installation has not granted it.
    Read,
    /// `packages = "none"`: the token never reads packages.
    None,
}

impl Packages {
    /// The word on a Box's record. `None` for the default, which is what a record of a Box
    /// launched before the key existed holds.
    pub fn stored(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Read => Some("read"),
            Self::None => Some("none"),
        }
    }

    /// The reverse of [`Self::stored`]. A word the record should never hold reads as the default.
    pub fn from_stored(word: Option<&str>) -> Self {
        match word {
            Some("read") => Self::Read,
            Some("none") => Self::None,
            _ => Self::Default,
        }
    }
}

/// The most sibling repositories one file may name. A renewal asks GitHub twice per name.
pub const MAX_SIBLINGS: usize = 16;

pub const MAX_GRANTS: usize = 16;

/// A `[[github.grants]]` repository: a name in the Box repository's owner, or `owner/name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantTarget {
    Bare(SiblingName),
    Owned { owner: SiblingName, name: SiblingName },
}

impl GrantTarget {
    pub fn parse(written: &str) -> Option<Self> {
        match written.split_once('/') {
            Some((owner, name)) => Some(Self::Owned {
                owner: SiblingName::parse(owner)?,
                name: SiblingName::parse(name)?,
            }),
            None => Some(Self::Bare(SiblingName::parse(written)?)),
        }
    }

    pub fn repository(&self, box_owner: &str) -> laravel::Result<Repository> {
        Ok(match self {
            Self::Bare(name) => format!("{box_owner}/{name}"),
            Self::Owned { owner, name } => format!("{owner}/{name}"),
        }
        .parse()?)
    }
}

impl fmt::Display for GrantTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bare(name) => write!(f, "{name}"),
            Self::Owned { owner, name } => write!(f, "{owner}/{name}"),
        }
    }
}

/// One `[[github.grants]]` entry: what the default branch approves a Box may ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub target: GrantTarget,
    pub permissions: GrantPermissions,
}

/// A repository name without its owner: `[A-Za-z0-9._-]{1,100}`, not `.` or `..`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SiblingName(String);

impl SiblingName {
    pub fn parse(name: &str) -> Option<Self> {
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
    "KITCHEN_JOT_TOKEN",
    "GH_TOKEN_EXPIRES_AT",
    "OP_SERVICE_ACCOUNT_TOKEN",
    "GH_HOST",
    "GH_ENTERPRISE_TOKEN",
    "GH_GIT_NAME",
    "GH_GIT_EMAIL",
    "GH_PUSH",
    "GH_FORK",
    "GH_FORK_FIRST",
    "GHCR_PULL_USER",
    "GHCR_PULL_TOKEN",
    "KITCHEN_GIT_CACHE",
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

/// A `kitchen-setup.toml` the reader accepts: what it read, and what it left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadSetup {
    pub setup: KitchenSetup,
    /// The tables and keys this version does not know, in the file's order. A file written for a
    /// newer Kitchen still launches on an older one, without them.
    pub left_out: Vec<LeftOut>,
}

/// A table or key the reader does not know and left out, by name only: the file is the
/// repository's text, so a warning carries none of its values. A name that is not a bare TOML key
/// is shown quoted, with every character outside printable ASCII escaped, so a warning is one
/// line in both readers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut(String);

/// The warning a Launch logs: `kitchen-setup.toml: ` and [`LeftOut::words`].
impl fmt::Display for LeftOut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "kitchen-setup.toml: {}", self.words())
    }
}

impl LeftOut {
    /// `[name]` for a table at the top, `name` for another key there, `[table] name` inside one.
    pub fn name(&self) -> &str {
        &self.0
    }

    /// The warning without its `kitchen-setup.toml: `, as `kitchen.py` words it after its own name.
    pub fn words(&self) -> String {
        format!("{} is unknown to this version and left out", self.0)
    }

    fn top(key: &str, value: &Value) -> Self {
        Self(if value.is_table() {
            format!("[{}]", key_shown(key))
        } else {
            key_shown(key)
        })
    }
}

const TOP: &[&str] = &["features", "setup", "secrets", "github", "agents", "image"];
const FEATURES: &[&str] = &["nesting", "kvm"];

/// Which part of a `kitchen-setup.toml` a reader reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Projection {
    /// All of it, `[image]` too.
    Full,
    /// All but `[image]`, which is skipped whatever it holds: a branch never selects an image.
    Branch,
}

impl KitchenSetup {
    /// The whole file, `[image]` included, for a full check of a repository's config.
    pub fn parse(text: &str) -> Result<ReadSetup, InvalidKitchenSetup> {
        Self::read(text, Projection::Full)
    }

    /// The file as a branch's setup: everything but `[image]`, which only the default branch's
    /// file decides ([`ImageConfig::parse_default`]). A wrong `[image]` on a branch is neither
    /// refused nor warned of.
    pub fn parse_branch(text: &str) -> Result<ReadSetup, InvalidKitchenSetup> {
        Self::read(text, Projection::Branch)
    }

    fn read(text: &str, projection: Projection) -> Result<ReadSetup, InvalidKitchenSetup> {
        let file = toml_file(text)?;
        if file.contains_key("env") {
            return refuse(
                "[env] is gone: the box keeps the secrets in ~/.kitchen-setup/env, outside the clone; read them from there",
            );
        }
        let (features, in_features) = features(file.get("features"))?;
        let (apt, in_setup) = apt(file.get("setup"))?;
        let (secrets, in_secrets) = secrets(file.get("secrets"))?;
        let (siblings, packages, grants, in_github) = github(file.get("github"))?;
        let (plugins, in_agents) = agents(file.get("agents"))?;
        let (image, in_image) = match projection {
            Projection::Full => image(file.get("image"))?,
            Projection::Branch => (None, Vec::new()),
        };
        let mut within = [in_features, in_setup, in_secrets, in_github, in_agents, in_image];
        let left_out = file
            .iter()
            .flat_map(|(key, value)| match TOP.iter().position(|known| known == key) {
                Some(at) => std::mem::take(&mut within[at]),
                None => vec![LeftOut::top(key, value)],
            })
            .collect();

        Ok(ReadSetup {
            setup: Self {
                features,
                apt,
                secrets,
                siblings,
                packages,
                grants,
                plugins,
                image,
            },
            left_out,
        })
    }
}

/// The file as a TOML table, refused as `kitchen.py` refuses it: Python's `tomllib` refuses a
/// byte order mark and reads TOML 1.0 alone.
fn toml_file(text: &str) -> Result<Table, InvalidKitchenSetup> {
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

    Ok(file)
}

fn image(table: Option<&Value>) -> Result<(Option<ImageConfig>, Vec<LeftOut>), InvalidKitchenSetup> {
    let Some(table) = table else {
        return Ok((None, Vec::new()));
    };
    let table = table_of(table, "[image]")?;
    let left_out = unknown(table, &["dockerfile", "files"], "[image]");
    let Some(written) = table.get("dockerfile") else {
        return refuse("[image] needs dockerfile = \"…\"");
    };
    let Some(dockerfile) = written.as_str().filter(|path| !path.is_empty()) else {
        return refuse(format!(
            "[image] dockerfile must be a path relative to the repository root, got {}",
            shown(written)
        ));
    };
    if let Some(fault) = path_fault(dockerfile) {
        return refuse(format!("[image] dockerfile {} {fault}", key_shown(dockerfile)));
    }
    let dockerfile = RepoPath(dockerfile.to_owned());
    let recipe = dockerfile.0.rsplit('/').next().unwrap_or_default().to_owned();

    let listed = table.get("files").map_or(Some(Vec::new()), |listed| {
        listed
            .as_array()
            .and_then(|list| list.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
    });
    let Some(paths) = listed else {
        return refuse(format!(
            "[image] files must be a list of paths relative to the Dockerfile's directory, got {}",
            shown(table.get("files").expect("a value that is not a list"))
        ));
    };
    let mut files: Vec<ContextPath> = Vec::new();
    for path in paths {
        if let Some(fault) = path_fault(path) {
            return refuse(format!("[image] files {} {fault}", key_shown(path)));
        }
        if path == recipe {
            return refuse(format!(
                "[image] files names {}, the Dockerfile itself, which is always sent",
                key_shown(path)
            ));
        }
        if files.iter().any(|file| file.0 == path) {
            return refuse(format!("[image] files names {} twice", key_shown(path)));
        }
        files.push(ContextPath(path.to_owned()));
    }

    Ok((Some(ImageConfig { dockerfile, files }), left_out))
}

/// Why a path of `[image]` is refused, checked in this order by both readers, or `None`.
fn path_fault(path: &str) -> Option<&'static str> {
    let parts: Vec<&str> = path.split('/').collect();
    let fault = if path.is_empty() {
        "is empty"
    } else if path.chars().any(char::is_control) {
        "has a control character"
    } else if path.contains('\\') {
        "has a backslash"
    } else if path.starts_with('/') {
        "is absolute"
    } else if path.ends_with('/') {
        "ends with /, which names a directory"
    } else if parts[0].contains(':') {
        "names a drive or a URL"
    } else if parts.iter().any(|part| part.is_empty()) {
        "has an empty component"
    } else if parts.iter().any(|part| matches!(*part, "." | "..")) {
        "has a . or .. component"
    } else if parts.iter().any(|part| part.eq_ignore_ascii_case(".git")) {
        "has a .git component"
    } else if path.contains(['*', '?', '[', ']']) {
        "has a glob character"
    } else {
        return None;
    };

    Some(fault)
}

fn features(table: Option<&Value>) -> Result<(Features, Vec<LeftOut>), InvalidKitchenSetup> {
    let mut features = Features::default();
    let Some(table) = table else {
        return Ok((features, Vec::new()));
    };
    let table = table_of(table, "[features]")?;
    for (name, need) in table.iter().filter(|(name, _)| FEATURES.contains(&name.as_str())) {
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

    Ok((features, unknown(table, FEATURES, "[features]")))
}

fn apt(setup: Option<&Value>) -> Result<(Vec<String>, Vec<LeftOut>), InvalidKitchenSetup> {
    let Some(setup) = setup else {
        return Ok((Vec::new(), Vec::new()));
    };
    let setup = table_of(setup, "[setup]")?;
    if setup.contains_key("run") {
        return refuse(
            "[setup] run is gone: the box runs the repo's mise task setup after mise install, so name the script there",
        );
    }
    let left_out = unknown(setup, &["apt"], "[setup]");
    let Some(packages) = setup.get("apt") else {
        return Ok((Vec::new(), left_out));
    };

    let packages = packages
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
        })?;

    Ok((packages, left_out))
}

fn agents(agents: Option<&Value>) -> Result<(Option<Vec<String>>, Vec<LeftOut>), InvalidKitchenSetup> {
    let Some(agents) = agents else {
        return Ok((None, Vec::new()));
    };
    let agents = table_of(agents, "[agents]")?;
    let left_out = unknown(agents, &["plugins"], "[agents]");
    let Some(plugins) = agents.get("plugins") else {
        return Ok((None, left_out));
    };

    let names = plugins
        .as_array()
        .and_then(|list| {
            list.iter()
                .map(|name| name.as_str().filter(|name| is_plugin_name(name)).map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| {
            InvalidKitchenSetup(format!(
                "[agents] plugins must be a list of plugin names, got {}",
                shown(plugins)
            ))
        })?;

    Ok((Some(names), left_out))
}

fn secrets(table: Option<&Value>) -> Result<(Vec<SecretAsk>, Vec<LeftOut>), InvalidKitchenSetup> {
    let Some(table) = table else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut secrets = Vec::new();
    let mut left_out = Vec::new();
    for (name, ask) in table_of(table, "[secrets]")? {
        let name = SecretName::parse(name)?;
        let Some(ask) = ask.as_table() else {
            return refuse(format!(
                "[secrets.{name}] must be a table with description and required"
            ));
        };
        left_out.extend(unknown(ask, &["description", "required"], &format!("[secrets.{name}]")));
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

    // The secrets page and the launch log list them by name.
    secrets.sort_by(|one, other| one.name.cmp(&other.name));

    Ok((secrets, left_out))
}

type GitHubTable = (Siblings, Packages, Vec<Grant>, Vec<LeftOut>);

fn github(github: Option<&Value>) -> Result<GitHubTable, InvalidKitchenSetup> {
    let Some(github) = github else {
        return Ok((Siblings::default(), Packages::default(), Vec::new(), Vec::new()));
    };
    let github = table_of(github, "[github]")?;
    let siblings = siblings(github)?;
    let packages = match github.get("packages") {
        None => Packages::Default,
        Some(value) => match value.as_str() {
            Some("read") => Packages::Read,
            Some("none") => Packages::None,
            _ => {
                return refuse(format!(
                    "[github] packages must be \"read\" or \"none\", got {}",
                    shown(value)
                ));
            }
        },
    };

    let (grants, mut in_grants) = grants(github.get("grants"))?;
    let mut left_out = Vec::new();
    for key in github.keys() {
        match key.as_str() {
            "grants" => left_out.append(&mut in_grants),
            "repositories" | "packages" => {}
            _ => left_out.push(LeftOut(format!("[github] {}", key_shown(key)))),
        }
    }

    Ok((siblings, packages, grants, left_out))
}

const GRANTS: &str = "[[github.grants]]";

fn grants(listed: Option<&Value>) -> Result<(Vec<Grant>, Vec<LeftOut>), InvalidKitchenSetup> {
    let Some(listed) = listed else {
        return Ok((Vec::new(), Vec::new()));
    };
    let entries = listed
        .as_array()
        .and_then(|list| list.iter().map(Value::as_table).collect::<Option<Vec<_>>>())
        .ok_or_else(|| {
            InvalidKitchenSetup(format!(
                "{GRANTS} must be an array of tables, each with repository and permissions"
            ))
        })?;

    let mut grants = Vec::new();
    let mut left_out = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        left_out.extend(unknown(entry, &["repository", "permissions"], GRANTS));
        let Some(written) = entry.get("repository") else {
            return refuse(format!("{GRANTS} needs repository = \"…\""));
        };
        let Some((repository, target)) = written
            .as_str()
            .and_then(|repository| Some((repository, GrantTarget::parse(repository)?)))
        else {
            return refuse(format!(
                "{GRANTS} repository must be a repository name, or owner/name, got {}",
                shown(written)
            ));
        };
        if !seen.insert(repository.to_ascii_lowercase()) {
            return refuse(format!("{GRANTS} names {repository} twice"));
        }
        let Some(permissions) = entry.get("permissions") else {
            return refuse(format!("{GRANTS} {repository} needs permissions = [\"name:level\", …]"));
        };
        let Some(words) = permissions
            .as_array()
            .and_then(|list| list.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
            .filter(|words| !words.is_empty())
        else {
            return refuse(format!(
                "{GRANTS} {repository}: permissions must be a non-empty list of name:level, got {}",
                shown(permissions)
            ));
        };
        let permissions = GrantPermissions::parse(words)
            .map_err(|bad| InvalidKitchenSetup(format!("{GRANTS} {repository}: {bad}")))?;
        grants.push(Grant { target, permissions });
    }
    if grants.len() > MAX_GRANTS {
        return refuse(format!(
            "{GRANTS} has {} entries; at most {MAX_GRANTS} are allowed",
            grants.len()
        ));
    }

    Ok((grants, left_out))
}

fn siblings(github: &Table) -> Result<Siblings, InvalidKitchenSetup> {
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

    let siblings = Siblings::of(&names).map_err(|invalid| match invalid {
        InvalidSiblings::NotAName => no_names(),
        InvalidSiblings::Twice(name) => InvalidKitchenSetup(format!("[github] repositories names {name} twice")),
        InvalidSiblings::TooMany(count) => InvalidKitchenSetup(format!(
            "[github] repositories has {count} names; at most {MAX_SIBLINGS} are allowed"
        )),
    })?;

    Ok(siblings)
}

fn refuse<T>(reason: impl Into<String>) -> Result<T, InvalidKitchenSetup> {
    Err(InvalidKitchenSetup(reason.into()))
}

/// The keys of `table` outside `known`, in the file's order.
fn unknown(table: &Table, known: &[&str], place: &str) -> Vec<LeftOut> {
    table
        .keys()
        .filter(|key| !known.contains(&key.as_str()))
        .map(|key| LeftOut(format!("{place} {}", key_shown(key))))
        .collect()
}

/// A key as a warning names it: bare when TOML would take it bare, else quoted as a TOML basic
/// string with `\"`, `\\` and every character outside printable ASCII escaped as `\uXXXX` or
/// `\UXXXXXXXX`.
fn key_shown(key: &str) -> String {
    if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) {
        return key.to_owned();
    }
    let mut shown = String::from('"');
    for c in key.chars() {
        match c {
            '"' | '\\' => {
                shown.push('\\');
                shown.push(c);
            }
            ' '..='~' => shown.push(c),
            c if u32::from(c) <= 0xffff => shown.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => shown.push_str(&format!("\\U{:08X}", u32::from(c))),
        }
    }
    shown.push('"');

    shown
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

/// `[A-Za-z0-9][A-Za-z0-9._-]*`, as `kitchen.py` checks a plugin name.
fn is_plugin_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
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
    /// Every Box asks for `/dev/kvm`, as kitchen-setup's did: the pinned tools use it. Every Box
    /// asks for nesting too: Docker's containers start only with it. Only `"required"` makes the
    /// absence of either stop the Launch. A host that refuses only nesting still gives `/dev/kvm`,
    /// so the try without nesting comes before the one without both.
    pub fn host_access(&self) -> Vec<HostAccess> {
        let wanted = HostAccess {
            nesting: true,
            kvm: true,
            vsock: self.kvm.is_some(),
        };
        let without_nesting = HostAccess {
            nesting: self.nesting == Some(Need::Required),
            ..wanted
        };
        let required = HostAccess {
            nesting: self.nesting == Some(Need::Required),
            kvm: self.kvm == Some(Need::Required),
            vsock: self.kvm.is_some(),
        };

        let mut attempts = vec![wanted];
        for access in [without_nesting, required] {
            if !attempts.contains(&access) {
                attempts.push(access);
            }
        }
        attempts
    }
}
