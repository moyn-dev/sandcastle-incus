//! The Kitchen's 1Password vault (ADR-0002), a second source of Repository secret values that an
//! operator turns on. The vault holds one item for each repository, titled `<owner>/<repo>`, with
//! a field `github-repository-id` that holds GitHub's id of the repository and a field for each
//! secret, labeled with its name, in any section.
//!
//! The Kitchen reads it with the `op` CLI, as it runs `sc`. The service account's token goes to
//! `op` alone: as `OP_SERVICE_ACCOUNT_TOKEN` in an environment cleared of everything else, never
//! into `BoxSecrets`, a log line, a prop or another process. What `op` says when it fails is kept
//! with the token replaced.

use std::collections::BTreeMap;
use std::fmt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::time::Duration;

use laravel::cache;
use laravel::prelude::*;
use laravel::process::{Process, ProcessTimedOut};
use laravel::time::ExactDuration;
use serde::{Deserialize, Serialize};

use crate::actions::github::{Repository, ResolvedRepository};
use crate::actions::repository_secrets::{MIN_LINE_CHARS, redactable};
use crate::config::one_password::OnePassword;

/// The label of the field that says which repository an item is for.
pub const ID_LABEL: &str = "github-repository-id";

/// What a Launch waits for both of `op`'s calls.
pub const AT_LAUNCH: Duration = Duration::from_secs(30);

/// What a page waits for both calls, so it still renders inside its route's 30 seconds.
pub const ON_A_PAGE: Duration = Duration::from_secs(10);

/// How long a page's read is kept. One service account serves every repository and its limits
/// are the account's, so the pages must not spend what the Launches need.
const KEPT_MINUTES: i64 = 5;

/// It outlives a restart, so a deploy costs no read.
const STORE: &str = "database";

/// The vault, when an operator turned 1Password on: its name and its token are both set.
pub struct Vault {
    name: String,
    token: String,
    bin: String,
}

pub fn vault() -> Option<Vault> {
    let config = laravel::config();
    let settings = config.section::<OnePassword>();
    let (name, token) = (settings.vault.trim(), settings.token.trim());
    if name.is_empty() || token.is_empty() {
        return None;
    }

    Some(Vault {
        name: name.to_owned(),
        token: token.to_owned(),
        bin: settings.bin.clone(),
    })
}

/// What the vault holds for a repository. `V` is a field's value at Launch, and [`Kept`] in the
/// listing's cache, which holds no value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Item<V> {
    /// `op` failed or ran out of time, and why, without the token.
    Unanswered(String),
    NoItem,
    SeveralItems,
    NoId,
    SeveralIds,
    /// The item's `github-repository-id` is not the repository's id.
    OtherId,
    /// The item's fields by label, without `github-repository-id`.
    Fields(BTreeMap<String, Field<V>>),
}

/// The fields of one label.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Field<V> {
    One(V),
    Several,
}

impl<V> fmt::Debug for Field<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::One(_) => "One(..)",
            Self::Several => "Several",
        })
    }
}

/// What the listing keeps of a field's value: whether a Launch would hand it over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kept {
    Usable,
    TooShort,
}

/// Why 1Password gives a secret no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lacks {
    Unanswered(String),
    NoItem,
    SeveralItems,
    NoId,
    SeveralIds,
    OtherId,
    NoField,
    SeveralFields,
    TooShort,
}

impl Lacks {
    /// The secret may have a value there, and the next read may find it.
    pub fn is_unanswered(&self) -> bool {
        matches!(self, Self::Unanswered(_))
    }

    /// One sentence for a person. It names labels, never a value of the item.
    pub fn why(&self, repository: &ResolvedRepository, name: &str) -> String {
        let title = repository.repository();
        match self {
            Self::Unanswered(why) => format!("1Password did not answer: {why}."),
            Self::NoItem => format!("The Kitchen's 1Password vault has no item titled {title}."),
            Self::SeveralItems => {
                format!("The Kitchen's 1Password vault has more than one item titled {title}, so none counts.")
            }
            Self::NoId => {
                format!("The 1Password item {title} has no field {ID_LABEL}, so it counts for no repository.")
            }
            Self::SeveralIds => {
                format!(
                    "The 1Password item {title} has more than one field {ID_LABEL}, so it counts for no repository."
                )
            }
            Self::OtherId => format!(
                "The 1Password item {title} is for another repository: its {ID_LABEL} is not {}, GitHub's id of {title}.",
                repository.id()
            ),
            Self::NoField => format!("The 1Password item {title} has no field {name}."),
            Self::SeveralFields => {
                format!("The 1Password item {title} has more than one field {name}, so none counts.")
            }
            Self::TooShort => format!(
                "The field {name} of the 1Password item {title} needs at least {MIN_LINE_CHARS} characters on each \
                 line, so a Launch's log can hide it."
            ),
        }
    }
}

impl<V> Item<V> {
    /// The field of the secret `name`, or why the item has none.
    pub fn field(&self, name: &str) -> Result<&V, Lacks> {
        match self {
            Self::Unanswered(why) => Err(Lacks::Unanswered(why.clone())),
            Self::NoItem => Err(Lacks::NoItem),
            Self::SeveralItems => Err(Lacks::SeveralItems),
            Self::NoId => Err(Lacks::NoId),
            Self::SeveralIds => Err(Lacks::SeveralIds),
            Self::OtherId => Err(Lacks::OtherId),
            Self::Fields(fields) => match fields.get(name) {
                None => Err(Lacks::NoField),
                Some(Field::Several) => Err(Lacks::SeveralFields),
                Some(Field::One(value)) => Ok(value),
            },
        }
    }
}

impl Item<String> {
    /// The value a Launch hands over for `name`: one the job log can hide.
    pub fn value(&self, name: &str) -> Result<&str, Lacks> {
        let value = self.field(name)?;
        if !redactable(value) {
            return Err(Lacks::TooShort);
        }

        Ok(value)
    }

    /// What the listing keeps of the item.
    pub fn kept(self) -> Item<Kept> {
        match self {
            Self::Unanswered(why) => Item::Unanswered(why),
            Self::NoItem => Item::NoItem,
            Self::SeveralItems => Item::SeveralItems,
            Self::NoId => Item::NoId,
            Self::SeveralIds => Item::SeveralIds,
            Self::OtherId => Item::OtherId,
            Self::Fields(fields) => Item::Fields(
                fields
                    .into_iter()
                    .map(|(label, field)| {
                        let kept = match field {
                            Field::One(value) if redactable(&value) => Field::One(Kept::Usable),
                            Field::One(_) => Field::One(Kept::TooShort),
                            Field::Several => Field::Several,
                        };
                        (label, kept)
                    })
                    .collect(),
            ),
        }
    }
}

impl Item<Kept> {
    /// Whether a Launch would get a value for `name`, and why not.
    pub fn holds(&self, name: &str) -> Result<(), Lacks> {
        match self.field(name)? {
            Kept::Usable => Ok(()),
            Kept::TooShort => Err(Lacks::TooShort),
        }
    }
}

impl Vault {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// For the job log to hide, should `op` print it.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The repository's item, with its values. Both of `op`'s calls share `within`.
    pub async fn item(&self, repository: &ResolvedRepository, within: Duration) -> Item<String> {
        match tokio::time::timeout(within, self.read(repository, within)).await {
            Ok(item) => item,
            Err(_) => Item::Unanswered(format!("op gave no answer within {} seconds", within.as_secs())),
        }
    }

    /// The repository's item as a page shows it, without values, read at most once in
    /// [`KEPT_MINUTES`] for a repository. A Launch never reads from here.
    pub async fn labels(&self, repository: &ResolvedRepository) -> laravel::Result<Item<Kept>> {
        let key = format!("one-password:item:{}", repository.id());

        cache::store(STORE)?
            .remember(&key, KEPT_MINUTES.minutes(), async || {
                Ok(self.item(repository, ON_A_PAGE).await.kept())
            })
            .await
    }

    async fn read(&self, repository: &ResolvedRepository, within: Duration) -> Item<String> {
        let listed = match self
            .op(["item", "list", "--vault", &self.name, "--format", "json"], within)
            .await
        {
            Ok(listed) => listed,
            Err(why) => return Item::Unanswered(why),
        };
        let id = match titled(&listed, repository.repository()) {
            Some(Titled::One(id)) => id,
            Some(Titled::None) => return Item::NoItem,
            Some(Titled::Several) => return Item::SeveralItems,
            None => return Item::Unanswered(UNREADABLE.to_owned()),
        };
        let item = match self
            .op(
                [
                    "item", "get", &id, "--vault", &self.name, "--reveal", "--format", "json",
                ],
                within,
            )
            .await
        {
            Ok(item) => item,
            Err(why) => return Item::Unanswered(why),
        };

        fields(&item, repository.id()).unwrap_or_else(|| Item::Unanswered(UNREADABLE.to_owned()))
    }

    /// What `op` printed, or why it printed nothing useful, without the token.
    async fn op<const N: usize>(&self, arguments: [&str; N], within: Duration) -> Result<String, String> {
        let config_dir = config_dir().map_err(|error| format!("the Kitchen could not make op's directory: {error}"))?;
        let mut command = vec![self.bin.as_str()];
        command.extend(arguments);
        // Without the cache `op` starts no daemon that would outlive the call...
        let ran = Process::new(command)
            .without_inheriting_env()
            .env("OP_SERVICE_ACCOUNT_TOKEN", &self.token)
            .env("OP_CONFIG_DIR", config_dir)
            .env("OP_CACHE", "false")
            .timeout(ExactDuration::from(within))
            .run()
            .await;

        let result = match ran {
            Ok(result) => result,
            Err(error) if error.downcast_ref::<ProcessTimedOut>().is_some() => {
                return Err(format!("op gave no answer within {} seconds", within.as_secs()));
            }
            Err(error) => return Err(self.hidden(&format!("the Kitchen could not run op: {error}"))),
        };
        if result.failed() {
            let said = said(&result.error_output());
            return Err(self.hidden(&match (said, result.exit_code()) {
                (Some(said), _) => format!("op failed: {said}"),
                (None, Some(code)) => format!("op failed with exit code {code}"),
                (None, None) => "op was stopped".to_owned(),
            }));
        }

        Ok(result.output().into_owned())
    }

    fn hidden(&self, text: &str) -> String {
        text.replace(&self.token, "[redacted]")
    }
}

const UNREADABLE: &str = "op printed what the Kitchen cannot read";

/// What `op` said last on stderr, without its `[ERROR] <date> <time>` prefix. The first line is
/// often `Using configuration at non-standard location`, because `OP_CONFIG_DIR` is set.
fn said(stderr: &str) -> Option<String> {
    let line = stderr.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    let line = match line.strip_prefix("[ERROR]") {
        Some(rest) => rest.trim_start().splitn(3, ' ').nth(2).unwrap_or(rest).trim(),
        None => line,
    };
    let line: String = line.trim_end_matches('.').chars().take(300).collect();

    (!line.is_empty()).then_some(line)
}

/// The directory `op` keeps its configuration in, the Kitchen's own and no one else's.
fn config_dir() -> std::io::Result<PathBuf> {
    let dir = laravel::config().app.storage_path("app/op");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;

    Ok(dir)
}

/// Which of the vault's items is the repository's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Titled {
    None,
    One(String),
    Several,
}

/// The item titled with the repository's name, without case, from what
/// `op item list --format json` printed. The Kitchen matches the titles itself, so case and
/// duplicates follow its rule and not the CLI's. `None` for output it cannot read.
pub fn titled(listed: &str, repository: &Repository) -> Option<Titled> {
    #[derive(Deserialize)]
    struct Listed {
        id: String,
        #[serde(default)]
        title: String,
    }

    let listed: Vec<Listed> = if listed.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(listed).ok()?
    };
    let title = repository.to_string();
    let mut matching = listed
        .into_iter()
        .filter(|item| item.title.trim().eq_ignore_ascii_case(&title));

    Some(match (matching.next(), matching.next()) {
        (None, _) => Titled::None,
        (Some(item), None) => Titled::One(item.id),
        (Some(_), Some(_)) => Titled::Several,
    })
}

/// The item's fields by label, from what `op item get --reveal --format json` printed, when its
/// one `github-repository-id` is `id`. `None` for output it cannot read. A parse error is never
/// shown: it can quote a value.
pub fn fields(item: &str, id: u64) -> Option<Item<String>> {
    #[derive(Deserialize)]
    struct Got {
        #[serde(default)]
        fields: Vec<GotField>,
    }
    #[derive(Deserialize)]
    struct GotField {
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        value: Option<String>,
    }

    let got: Got = serde_json::from_str(item).ok()?;
    let mut ids = Vec::new();
    let mut fields: BTreeMap<String, Field<String>> = BTreeMap::new();
    for field in got.fields {
        let Some(label) = field.label else {
            continue;
        };
        let value = field.value.unwrap_or_default();
        if label == ID_LABEL {
            ids.push(value);
            continue;
        }
        fields
            .entry(label)
            .and_modify(|known| *known = Field::Several)
            .or_insert(Field::One(value));
    }

    Some(match ids.as_slice() {
        [] => Item::NoId,
        [one] if one.trim().parse::<u64>() == Ok(id) => Item::Fields(fields),
        [_] => Item::OtherId,
        _ => Item::SeveralIds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository() -> Repository {
        "moyn-dev/Kitchen".parse().unwrap()
    }

    #[test]
    fn the_item_is_the_one_titled_with_the_repositorys_name_without_case() {
        let listed = r#"[
            {"id": "aaa", "title": "moyn-dev/other", "vault": {"id": "v", "name": "kitchen"}},
            {"id": "bbb", "title": "Moyn-Dev/kitchen", "vault": {"id": "v", "name": "kitchen"}}
        ]"#;
        assert_eq!(titled(listed, &repository()), Some(Titled::One("bbb".to_owned())));

        let twice = r#"[{"id": "a", "title": "moyn-dev/kitchen"}, {"id": "b", "title": "MOYN-DEV/KITCHEN"}]"#;
        assert_eq!(titled(twice, &repository()), Some(Titled::Several));

        assert_eq!(titled("[]", &repository()), Some(Titled::None));
        assert_eq!(titled("", &repository()), Some(Titled::None));
        assert_eq!(titled("[ERROR] nothing", &repository()), None);
    }

    fn item(fields: &str) -> String {
        format!(r#"{{"id": "bbb", "title": "moyn-dev/kitchen", "fields": [{fields}]}}"#)
    }

    #[test]
    fn a_label_counts_in_any_section_and_the_id_must_be_the_repositorys() {
        let got = item(
            r#"{"id": "1", "type": "STRING", "label": "github-repository-id", "value": "42"},
               {"id": "2", "type": "CONCEALED", "label": "API_KEY", "value": "sk-live-0123456789"},
               {"id": "3", "type": "CONCEALED", "label": "MIRROR_TOKEN", "value": "mirror-0123456789",
                "section": {"id": "s", "label": "Mirror"}},
               {"id": "4", "type": "CONCEALED", "label": "TWICE", "value": "first-value-123"},
               {"id": "5", "type": "CONCEALED", "label": "TWICE", "value": "second-value-123",
                "section": {"id": "s", "label": "Mirror"}},
               {"id": "6", "type": "CONCEALED", "label": "SHORT", "value": "1234567"},
               {"id": "7", "type": "STRING", "label": "EMPTY"},
               {"id": "8", "type": "STRING"}"#,
        );
        let read = fields(&got, 42).expect("an item");
        assert_eq!(read.value("API_KEY"), Ok("sk-live-0123456789"));
        assert_eq!(read.value("MIRROR_TOKEN"), Ok("mirror-0123456789"));
        assert_eq!(read.value("TWICE"), Err(Lacks::SeveralFields));
        assert_eq!(read.value("SHORT"), Err(Lacks::TooShort));
        assert_eq!(read.value("EMPTY"), Err(Lacks::TooShort));
        assert_eq!(read.value("ABSENT"), Err(Lacks::NoField));
        assert_eq!(read.value(ID_LABEL), Err(Lacks::NoField));

        let kept = read.kept();
        assert_eq!(kept.holds("API_KEY"), Ok(()));
        assert_eq!(kept.holds("SHORT"), Err(Lacks::TooShort));
        assert_eq!(kept.holds("TWICE"), Err(Lacks::SeveralFields));
        assert!(!serde_json::to_string(&kept).unwrap().contains("sk-live"));

        assert_eq!(fields(&got, 43), Some(Item::OtherId));
        let no_id = item(r#"{"id": "2", "label": "API_KEY", "value": "sk-live-0123456789"}"#);
        assert_eq!(fields(&no_id, 42), Some(Item::NoId));
        let two_ids = item(
            r#"{"id": "1", "label": "github-repository-id", "value": "42"},
               {"id": "2", "label": "github-repository-id", "value": "42"}"#,
        );
        assert_eq!(fields(&two_ids, 42), Some(Item::SeveralIds));
        assert_eq!(fields("not json", 42), None);
    }

    #[test]
    fn what_op_said_is_its_last_line_without_the_prefix() {
        let stderr = "Using configuration at non-standard location \"/srv/kitchen/storage/app/op\"\n\
                      [ERROR] 2026/12/14 12:42:59 Signin credentials are not compatible with the provided user auth from server\n";
        assert_eq!(
            said(stderr).as_deref(),
            Some("Signin credentials are not compatible with the provided user auth from server")
        );
        assert_eq!(said("rate limited.\n").as_deref(), Some("rate limited"));
        assert_eq!(said("\n  \n"), None);
    }

    #[test]
    fn a_field_never_shows_its_value_in_debug() {
        let field = Field::One("sk-live-0123456789".to_owned());
        assert_eq!(format!("{field:?}"), "One(..)");
    }
}
