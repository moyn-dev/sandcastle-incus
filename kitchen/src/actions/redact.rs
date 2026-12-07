//! What must not reach a browser from a transcript, whatever the agent wrote: tokens in their
//! known shapes and private addresses. Every page that shows a transcript, from a running Box or
//! from an Archive, shows only what went through here.

use std::sync::LazyLock;

use regex::Regex;

use crate::actions::github_app::InstallationToken;
use crate::actions::transcript::{self, Entry};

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
        pattern: r"(?i)(?P<kind>bearer)(?P<sp>\s+)[A-Za-z0-9._~+/=-]{16,}",
        replacement: "${kind}${sp}[secret]",
    },
    // Prefixes rare enough to need no word boundary, so a token glued to a word is still one:
    // GitHub's personal, OAuth, user-to-server, server-to-server and refresh tokens, Anthropic's
    // keys, GitLab's, Tailscale's, and the secret a Box renews its GitHub token with. GitHub's
    // installation token is `GHS`, the shape `InstallationToken` takes from GitHub, so a token
    // the Kitchen handed a Box goes whole, to its last character.
    Rule {
        pattern: r"(?:GHS|gh[pousr]_[A-Za-z0-9]{20,}|kitchen_box_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-ant-[A-Za-z0-9_-]{20,}|glpat-[A-Za-z0-9_-]{20,}|tskey-[A-Za-z0-9-]{20,})",
        replacement: "[secret]",
    },
    // Model providers: OpenAI (`sk-..`), Google (`AIza..`), xAI, Hugging Face; npm.
    Rule {
        pattern: r"{B}(?:sk-[A-Za-z0-9_-]{20,}|AIza[0-9A-Za-z_-]{30,}|xai-[A-Za-z0-9]{20,}|hf_[A-Za-z0-9]{20,}|npm_[A-Za-z0-9]{30,})",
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

/// What one transcript line shows, redacted. The line is redacted before it is parsed, because
/// the parser clips a long text and a token cut in half by the clip no longer has its shape;
/// each field is redacted again after, for a value that only takes its shape once decoded.
pub fn entries(line: &str) -> Vec<Entry> {
    transcript::entries(&redact(line))
        .into_iter()
        .map(|entry| Entry {
            at: redact(&entry.at),
            text: redact(&entry.text),
            name: redact(&entry.name),
            r#ref: redact(&entry.r#ref),
            ..entry
        })
        .collect()
}

/// [`transcript::read`], redacted: what the whole lines of `chunk` show. An Archive's pages read
/// a transcript through this.
pub fn read(chunk: &[u8]) -> Vec<Entry> {
    String::from_utf8_lossy(chunk).lines().flat_map(entries).collect()
}
