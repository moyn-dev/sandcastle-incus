//! What must not reach a browser from a transcript, whatever the agent wrote: tokens in their
//! known shapes, private addresses, and the values the Kitchen holds for the Box's repository,
//! whatever they look like. Every page and `/api/cli` answer that shows a transcript, from a
//! running Box or from an Archive, shows only what went through a [`Redactor`].

use std::borrow::Cow;
use std::sync::LazyLock;

use aho_corasick::AhoCorasick;
use regex::Regex;

use crate::actions::github::Repository;
use crate::actions::github_app::InstallationToken;
use crate::actions::transcript::{self, Entry, Session};
use crate::actions::{given_secrets, links, one_password, repository_secrets};
use crate::config::launch::Launch;
use crate::models::{Archive, BoxRecord};

/// One shape of a secret, and what it becomes. Named groups keep what stands before the value,
/// such as a variable's name, so a reader still sees that something was there.
struct Rule {
    pattern: &'static str,
    replacement: &'static str,
}

/// `{B}` in a pattern: the start of a token. A word boundary, or a JSON escape such as `\n` or
/// `\t`, because the raw line, and a tool's input shown as JSON, have the token right after one.
/// The group `b` keeps that character.
const BOUNDARY: &str = r"(?P<b>\A|[^A-Za-z0-9_]|\\[nrtbf])";

const SECRET: &str = "${b}[secret]";
const ADDRESS: &str = "${b}[private address]";

/// The characters of an unquoted value. A value starts with neither a digit nor `:`, `(` or `[`,
/// so `"tokens": 12345678`, `Token::new` and `token: [..]` stay; a numeric secret is not caught.
const VALUE: &str = r#"[^\s"'\\&,;}<>()\[\]0-9:][^\s"'\\&,;}<>()\[\]]{7,}"#;

/// `OCTET` in a pattern: 0 to 255, also zero-padded.
const OCTET: &str = r"(?:25[0-5]|2[0-4]\d|[01]?\d?\d)";

/// In order: a rule that keeps a name runs before the bare token rules, so a reader sees
/// `GH_TOKEN=[secret]` rather than only `[secret]`.
const RULES: &[Rule] = &[
    // A private key block to its end. One cut off ends at the end of its text or its JSON string,
    // so the raw line stays JSON.
    Rule {
        pattern: r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
        replacement: "[private key]",
    },
    Rule {
        pattern: r#"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----(?:[^"\\]|\\.)*"#,
        replacement: "[private key]",
    },
    // A quoted value of a name that says it is a secret: `"password": "two words"`,
    // `PASSWORD='p@ss word'`.
    Rule {
        pattern: r#"(?i)(?P<name>\b[a-z0-9_.-]*(?:token|secret|password|passwd|passphrase|credentials?|api[_-]?key|access[_-]?key|private[_-]?key|app_key|auth[_-]?key))(?P<sep>\\?"?\s*[=:]\s*\\?")(?:[^"\\]|\\[^"])+"#,
        replacement: "${name}${sep}[secret]",
    },
    Rule {
        pattern: r#"(?i)(?P<name>\b[a-z0-9_.-]*(?:token|secret|password|passwd|passphrase|credentials?|api[_-]?key|access[_-]?key|private[_-]?key|app_key|auth[_-]?key))(?P<sep>["']?\s*[=:]\s*')[^'\n]+"#,
        replacement: "${name}${sep}[secret]",
    },
    // `NAME=value`, `name: value`, and as a flag `--name value`, for a name that says it is a secret: the
    // refresh tokens a Box keeps (`GH_REFRESH_TOKEN`, `refresh_token=`), passwords, API keys,
    // `--cloudflare-token`, `X-Api-Key:`.
    Rule {
        pattern: r#"(?i)(?P<name>\b[a-z0-9_.-]*(?:token|secret|password|passwd|passphrase|credentials?|api[_-]?key|access[_-]?key|private[_-]?key|app_key|auth[_-]?key))(?P<sep>\\?["']?\s*[=:]\s*\\?["']?)VALUE"#,
        replacement: "${name}${sep}[secret]",
    },
    Rule {
        pattern: r#"(?i)(?P<name>--[a-z0-9-]*(?:token|secret|password|passphrase|key))(?P<sep>\s+)VALUE"#,
        replacement: "${name}${sep}[secret]",
    },
    // The Kitchen's pairing links (`/pair#token=..`, `t3code://pair?token=..`), also
    // percent-encoded, and any URL that carries a token or code in its query or fragment.
    Rule {
        pattern: r#"(?i)(?P<key>(?:[?#&]|%23|%3F|%26)(?:token|code|key|access_token|refresh_token)(?:=|%3D))(?:[^&\s"'\\<>%]|%[0-9A-F]{2})+"#,
        replacement: "${key}[secret]",
    },
    // A password in a URL (`postgres://app:pw@db`) and in `curl -u user:password`.
    Rule {
        pattern: r#"(?P<user>[a-zA-Z][a-zA-Z0-9+.-]*://[^\s:/@"'\\]+:)[^\s@/"'\\]+@"#,
        replacement: "${user}[secret]@",
    },
    Rule {
        pattern: r#"(?P<flag>(?:\s-u|--user)\s+[^\s:"'\\]+:)[^\s"'\\]+"#,
        replacement: "${flag}[secret]",
    },
    // `Authorization: Bearer ..`, `Basic ..` and `token ..`, a cookie header, and a bearer token
    // anywhere, also after a word character (`my_bearer ..`).
    Rule {
        pattern: r#"(?i)(?P<head>authorization\\?["']?\s*[:=]\s*\\?["']?(?:bearer|basic|token)\s+)[^\s"'\\]+"#,
        replacement: "${head}[secret]",
    },
    Rule {
        pattern: r#"(?i)(?P<head>\bcookie\s*:\s*)[^\n"\\]+"#,
        replacement: "${head}[secret]",
    },
    Rule {
        pattern: r"(?i)(?P<kind>bearer)(?P<sp>\s+|%20|\+)[A-Za-z0-9._~+/=%-]{16,}",
        replacement: "${kind}${sp}[secret]",
    },
    // Prefixes rare enough to need no word boundary, so a token glued to a word is still one:
    // GitHub's personal, OAuth, user-to-server, server-to-server and refresh tokens, Anthropic's
    // keys, GitLab's, Tailscale's, and the secrets a Box renews its GitHub token and reads a link with. GitHub's
    // installation token is `GHS`, the shape `InstallationToken` takes from GitHub, so a token
    // the Kitchen handed a Box goes whole, to its last character.
    Rule {
        pattern: r"(?:jot_at_[a-zA-Z0-9_-]+\.[a-zA-Z0-9_-]+|GHS|gh[pousr]_[A-Za-z0-9]{20,}|kitchen_box_[A-Za-z0-9]{20,}|kitchen_read_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-ant-[A-Za-z0-9_-]{20,}|glpat-[A-Za-z0-9_-]{20,}|tskey-[A-Za-z0-9-]{20,})",
        replacement: "[secret]",
    },
    // Model providers: OpenAI (`sk-..`), Google (`AIza..`), xAI, Hugging Face; npm.
    Rule {
        pattern: r"{B}(?:sk-[A-Za-z0-9_-]{20,}|AIza[0-9A-Za-z_-]{30,}|xai-[A-Za-z0-9]{20,}|hf_[A-Za-z0-9]{20,}|npm_[A-Za-z0-9]{30,})",
        replacement: SECRET,
    },
    // X's app-only key (#613, ADR-0010 decision 6), also one the Kitchen cannot name: a run of
    // `A`, then base64 with escapes such as `%2F` and `%3D`, or decoded as `+`, `/` and `=`. A
    // base64 blob with 20 `A` in a row and then 20 more characters is hidden too: it garbles
    // shown data and leaks nothing.
    Rule {
        pattern: r"{B}A{20,}[A-Za-z0-9%._+/=-]{20,}",
        replacement: SECRET,
    },
    // Others a Box is likely to hold: 1Password service accounts, Slack, AWS access key ids.
    Rule {
        pattern: r"{B}(?:ops_[A-Za-z0-9_-]{20,}|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})",
        replacement: SECRET,
    },
    // A JSON web token, and the Kitchen's own encrypted values (`APP_KEY` encryption is base64
    // JSON, so it starts `eyJ` too).
    Rule {
        pattern: r"{B}eyJ[A-Za-z0-9_+/=.-]{30,}",
        replacement: SECRET,
    },
    // A Laravel key (`APP_KEY=base64:..`) written without its name.
    Rule {
        pattern: r"{B}base64:[A-Za-z0-9+/]{40,}={0,2}",
        replacement: SECRET,
    },
    // Private IPv4: 10/8, 172.16/12, 192.168/16, the shared range 100.64/10 that Tailscale uses,
    // and link-local 169.254/16, with octets zero-padded or not (`192.168.001.010`). Also in a
    // host name such as `ip-10-0-0-5`.
    Rule {
        pattern: r"{B}(?:10(?:\.OCTET){3}|172\.(?:1[6-9]|2\d|3[01])(?:\.OCTET){2}|192\.168(?:\.OCTET){2}|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])(?:\.OCTET){2}|169\.254(?:\.OCTET){2})\b",
        replacement: ADDRESS,
    },
    Rule {
        pattern: r"(?i)\bip-(?:10(?:-\d{1,3}){3}|172-(?:1[6-9]|2\d|3[01])(?:-\d{1,3}){2}|192-168(?:-\d{1,3}){2})\b",
        replacement: "[private address]",
    },
    // Private IPv6: unique local fc00::/7 (Tailscale's fd7a:115c:a1e0::/48 among them) and
    // link-local fe80::/10.
    Rule {
        pattern: r"(?i){B}(?:f[cd][0-9a-f]{2}|fe[89ab][0-9a-f]):(?:[0-9a-f]{0,4}:){1,6}[0-9a-f]{0,4}",
        replacement: ADDRESS,
    },
    // A tailnet's names.
    Rule {
        pattern: r"(?i)\b(?:[a-z0-9-]+\.)+ts\.net\b",
        replacement: "[private address]",
    },
];

static COMPILED: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    RULES
        .iter()
        .map(|rule| {
            let pattern = rule
                .pattern
                .replace("{B}", BOUNDARY)
                .replace("VALUE", VALUE)
                .replace("OCTET", OCTET)
                .replace("GHS", InstallationToken::PATTERN);
            (
                Regex::new(&pattern).expect("a redaction rule compiles"),
                rule.replacement,
            )
        })
        .collect()
});

/// `text` with every secret and private address replaced.
pub fn redact(text: &str) -> String {
    COMPILED.iter().fold(text.to_owned(), |text, (pattern, replacement)| {
        pattern.replace_all(&text, *replacement).into_owned()
    })
}

/// What a reader is shown of a Box's sessions, what a job's log stores, and what a summary sends:
/// the values the Kitchen knows, replaced wherever they stand, and after them the shape rules.
#[derive(Clone, Default)]
pub struct Redactor {
    /// Every spelling of every known value, sorted and without doubles.
    known: Vec<String>,
    /// Finds all of `known` in one pass over a text. `None` while nothing is known.
    finder: Option<AhoCorasick>,
}

/// Never the values.
impl std::fmt::Debug for Redactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Redactor({} known)", self.known.len())
    }
}

impl Redactor {
    /// The shape rules alone.
    pub fn shapes() -> Self {
        Self::default()
    }

    /// The shape rules and `values`, at the floor a page uses: a value or a line of one shorter
    /// than `MIN_LINE_CHARS` is left alone, because a secret `1` would blank the page and hide
    /// nothing. The secrets page takes no such value.
    pub fn knowing(values: impl IntoIterator<Item = String>) -> Self {
        Self::shapes().and(values, repository_secrets::MIN_LINE_CHARS)
    }

    /// Also `values`. A value counts whole and by each of its lines, since a tool may print one
    /// line of it. Each of those counts as it is, as JSON spells it, once and twice over (a raw
    /// transcript line is JSON, and a tool's input inside it is JSON again), and as a URL spells
    /// it ([`url_spellings`]). Base64 of a value is not among them. Nothing shorter than
    /// `shortest` bytes counts.
    pub fn and(mut self, values: impl IntoIterator<Item = String>, shortest: usize) -> Self {
        for value in values {
            let lines: Vec<String> = value.lines().map(|line| line.trim().to_owned()).collect();
            for plain in std::iter::once(value).chain(lines) {
                if plain.is_empty() || plain.len() < shortest {
                    continue;
                }
                let once = json_escaped(&plain);
                let twice = json_escaped(&once);
                self.known.extend(url_spellings(&plain));
                self.known.extend([twice, once, plain]);
            }
        }
        self.found()
    }

    /// Also everything `other` knows.
    pub fn merged(mut self, other: Self) -> Self {
        self.known.extend(other.known);

        self.found()
    }

    fn found(mut self) -> Self {
        self.known.sort();
        self.known.dedup();
        self.finder = (!self.known.is_empty())
            .then(|| AhoCorasick::new(&self.known).expect("the known values build one automaton"));

        self
    }

    /// For the sessions of a running Box: what its Launches gave it, which holds a value that was
    /// replaced or removed since, what its repository's secrets hold now, the model proxy's key
    /// and the token of the Kitchen's 1Password vault. A value that cannot be read is an error: the page shows nothing, and a Launch, whose
    /// log every reader of the repository sees, stops ([`undecryptable`]).
    pub async fn of_box(record: &BoxRecord) -> laravel::Result<Self> {
        let given = given_secrets::of_box(&record.machine, record.created_at).await?;

        Self::of(record.target()?.repository(), given).await
    }

    /// For the sessions in an archive: what the Box was given, for as long as the Kitchen keeps
    /// that, which is until the archive's summary is done for a stored value and until the
    /// archive expires for 1Password and personal jot tokens; what the repository's secrets hold now; the model
    /// proxy's key and the token of the Kitchen's 1Password vault. After the summary, a stored value that was replaced or removed is not
    /// known any more, and only its shape can still hide it. An archive with a Box ID knows what
    /// every archive of its Box holds: a capture set aside holds none of it itself.
    pub async fn of_archive(archive: &Archive) -> laravel::Result<Self> {
        let given = match archive.box_id {
            Some(box_id) => given_secrets::of_box_archives(box_id).await?,
            None => given_secrets::of_archive(archive.id).await?,
        };
        // An archive outlives its repository's name. A name that is none has no secrets page, so
        // no stored value.
        let repository = archive.repository().ok().flatten();

        Self::of(repository.as_ref(), given).await
    }

    /// For a bake's log: what the repository's secrets hold now, the model proxy's key and the
    /// token of the Kitchen's 1Password vault. A bake gives no Box anything.
    pub async fn of_repository(repository: &Repository) -> laravel::Result<Self> {
        Self::of(Some(repository), Vec::new()).await
    }

    async fn of(repository: Option<&Repository>, given: Vec<String>) -> laravel::Result<Self> {
        let stored = match repository {
            Some(repository) => repository_secrets::stored_under_name(repository).await?,
            None => Vec::new(),
        };
        let config = laravel::config();
        let launch = config.section::<Launch>();
        let proxy_key = launch.proxy_api_key.clone();
        let link_proxy_key = launch.link_proxy_api_key.clone();
        let pull_token = launch.ghcr_pull_token.clone();
        // No Box gets the token, but a Launch's log holds what `op` says.
        let op_token = one_password::vault().map(|vault| vault.token().to_owned());
        // No Box gets X's key either (#613); it is the Kitchen's alone. Both the deploy setting and
        // the saved key, since the deploy setting stays in the env file when the saved key wins.
        let x_keys = links::key::known().await?;

        Ok(Self::knowing(
            given
                .into_iter()
                .chain(stored.into_iter().map(|secret| secret.value.into_inner()))
                .chain(proxy_key)
                .chain(link_proxy_key)
                .chain(pull_token)
                .chain(op_token)
                .chain(x_keys),
        ))
    }

    /// `text` with every known value, secret shape and private address replaced.
    pub fn text(&self, text: &str) -> String {
        redact(&self.known_values(text, "[secret]"))
    }

    /// `text`, which was cut before a value in it was known, without the start of a known value at
    /// its end. Fewer than `CUT_CHARS` bytes of one stay: they hide in any text.
    pub fn without_cut_value(&self, text: &str) -> String {
        const CUT_CHARS: usize = 4;
        let start = text
            .char_indices()
            .map(|(at, _)| at)
            .filter(|at| text.len() - at >= CUT_CHARS)
            .find(|at| {
                let end = &text[*at..];
                // `known` is sorted, so the values that start with `end` begin where it would stand.
                let from = self.known.partition_point(|value| value.as_str() < end);
                self.known.get(from).is_some_and(|value| value.starts_with(end))
            });

        match start {
            Some(at) => format!("{}[secret]", &text[..at]),
            None => text.to_owned(),
        }
    }

    /// [`Self::text`] of a text that something cut from a longer one: its end may hold the start of a
    /// secret, which nothing can recognize, so the end is left out, as far as a secret can reach. The
    /// word the cut went through goes before anything is redacted: a rule may need what stood after
    /// it, as a password in a URL needs its `@`, and such a word has no longest length.
    pub fn text_cut_short(&self, text: &str) -> String {
        /// The start of a token this long already has its shape.
        const SHAPE_CHARS: usize = 512;
        let whole_words = text.rfind(char::is_whitespace).map_or("", |end| &text[..end]);
        let redacted = self.text(whole_words);
        let kept = redacted.chars().count().saturating_sub(self.longest().max(SHAPE_CHARS));

        redacted.chars().take(kept).collect()
    }

    /// `text` with every known value replaced by `marker`, and no shape rule applied. All places
    /// a value stands are found first and joined where they overlap or touch, so two values that
    /// share a piece of the text leave nothing of either.
    pub fn known_values<'a>(&self, text: &'a str, marker: &str) -> Cow<'a, str> {
        let found = self.found_in(text);
        if found.is_empty() {
            return Cow::Borrowed(text);
        }

        let mut replaced = String::with_capacity(text.len());
        let mut copied = 0;
        for (start, end) in found {
            replaced.push_str(&text[copied..start]);
            replaced.push_str(marker);
            copied = end;
        }
        replaced.push_str(&text[copied..]);

        Cow::Owned(replaced)
    }

    /// Where the known values stand in `text`, as byte ranges in order, joined where they overlap
    /// or touch.
    fn found_in(&self, text: &str) -> Vec<(usize, usize)> {
        let Some(finder) = &self.finder else {
            return Vec::new();
        };
        let mut found: Vec<(usize, usize)> = finder
            .find_overlapping_iter(text)
            .map(|found| (found.start(), found.end()))
            .collect();
        found.sort_unstable();
        let mut joined: Vec<(usize, usize)> = Vec::with_capacity(found.len());
        for (start, end) in found {
            match joined.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => joined.push((start, end)),
            }
        }

        joined
    }

    /// The bytes of the longest spelling of a known value: a cut further than that from a value
    /// cannot split it.
    pub fn longest(&self) -> usize {
        self.known.iter().map(String::len).max().unwrap_or(0)
    }

    /// The part `keep` (a byte range on character boundaries) of `text`, redacted as [`Self::text`]
    /// redacts: a known value that reaches into `keep` is replaced whole, so `text` must hold
    /// [`Self::longest`] bytes on each side of `keep` that it cut from a longer text.
    pub fn text_within(&self, text: &str, keep: std::ops::Range<usize>) -> String {
        let (mut start, mut end) = (keep.start, keep.end);
        for (from, to) in self.found_in(text) {
            if from < keep.end && to > keep.start {
                start = start.min(from);
                end = end.max(to);
            }
        }

        self.text(&text[start..end])
    }

    /// A session as a list shows it. Its path is redacted: a project directory is named for the
    /// directory the agent worked in.
    pub fn session(&self, session: Session) -> Session {
        Session {
            path: self.text(&session.path),
            parent: session.parent.map(|parent| self.text(&parent)),
            ..session
        }
    }

    /// What one transcript line shows, redacted. The line is redacted before it is parsed,
    /// because the parser clips a long text and a value cut in half by the clip is no longer
    /// found; each field is redacted again after, for a value that only shows once decoded.
    pub fn entries(&self, line: &str) -> Vec<Entry> {
        self.entries_with(line, transcript::entries)
    }

    /// [`Self::entries`] for a transcript of another agent, read by `parse`.
    pub fn entries_with(&self, line: &str, parse: impl Fn(&str) -> Vec<Entry>) -> Vec<Entry> {
        self.read_entries(parse(&self.text(line)))
    }

    /// Entries read from a record that holds its texts encoded, such as agy's protobuf, where the
    /// record's own bytes show no value: each text is redacted whole, before anything clips it.
    pub fn read_entries(&self, entries: Vec<Entry>) -> Vec<Entry> {
        entries
            .into_iter()
            .map(|entry| Entry {
                at: self.text(&entry.at),
                text: self.text(&entry.text),
                name: self.text(&entry.name),
                r#ref: self.text(&entry.r#ref),
                ..entry
            })
            .collect()
    }
}

/// `text` as it stands inside a JSON string.
/// Whether a stored value that could not be decrypted is among the error's causes, which is what
/// an `APP_KEY` change without `APP_PREVIOUS_KEYS` leaves behind. An `Encrypted` column's failure
/// arrives inside the database's decoding error, boxed in a type of the framework's that is not
/// public, so a cause is known by what it says and not by its type.
pub fn undecryptable(failed: &laravel::Error) -> bool {
    use laravel::crypt::DecryptError::{Failed, InvalidMac, InvalidPayload};

    let says = [InvalidPayload, InvalidMac, Failed].map(|cause| cause.to_string());

    failed.chain().any(|cause| says.contains(&cause.to_string()))
}

fn json_escaped(text: &str) -> String {
    let quoted = serde_json::Value::from(text).to_string();

    quoted[1..quoted.len() - 1].to_owned()
}

/// `value` as a URL spells it, where that differs from the value: percent-encoded, with upper and
/// lower case hex and a space as `%20` or `+`, keeping the characters each of these encoders
/// keeps: RFC 3986's unreserved ones (Python `quote(safe="")`, Go), those and `/` (Python
/// `quote`), those and `!'()*` (JavaScript `encodeURIComponent`), and `*-._` (HTML forms, Java).
fn url_spellings(value: &str) -> Vec<String> {
    const KEPT: [&str; 4] = ["-._~", "-._~/", "-._~!'()*", "*-._"];

    let mut spellings = Vec::new();
    for kept in KEPT {
        for plus in [false, true] {
            let upper = percent_encoded(value, kept, plus);
            if upper == value {
                continue;
            }
            spellings.push(lower_hex(&upper));
            spellings.push(upper);
        }
    }

    spellings
}

/// `value` with every byte percent-encoded that is no ASCII letter or digit and not in `kept`.
fn percent_encoded(value: &str, kept: &str, space_as_plus: bool) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || kept.as_bytes().contains(&byte) {
            encoded.push(char::from(byte));
        } else if byte == b' ' && space_as_plus {
            encoded.push('+');
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }

    encoded
}

/// `encoded` with the hex digits of every `%XX` in lower case.
fn lower_hex(encoded: &str) -> String {
    let mut lowered = String::with_capacity(encoded.len());
    let mut hex_left = 0;
    for c in encoded.chars() {
        if hex_left > 0 {
            hex_left -= 1;
            lowered.push(c.to_ascii_lowercase());
        } else {
            hex_left = if c == '%' { 2 } else { 0 };
            lowered.push(c);
        }
    }

    lowered
}
