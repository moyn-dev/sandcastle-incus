//! What must not reach a browser from a transcript, whatever the agent wrote: tokens in their
//! known shapes and private addresses. Every page that shows a transcript, from a running Box or
//! from an Archive, shows only what went through here.

use std::sync::LazyLock;

use regex::Regex;

use crate::actions::transcript::{self, Entry};

/// One shape of a secret, and what it becomes. `$1` keeps the part before the value, such as a
/// variable's name, so a reader still sees that something was there.
struct Rule {
    pattern: &'static str,
    replacement: &'static str,
}

const SECRET: &str = "[secret]";

/// In order: a rule that keeps a name runs before the bare token rules, so a reader sees
/// `GH_TOKEN=[secret]` rather than only `[secret]`.
const RULES: &[Rule] = &[
    // A private key block, to its end or, cut off, to the end of the text.
    Rule {
        pattern: r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\z)",
        replacement: "[private key]",
    },
    // `NAME=value`, `"name": "value"`, `name: value` for a name that says it is a secret: the
    // refresh tokens a Box keeps (`GH_REFRESH_TOKEN`, `refresh_token=`), passwords, API keys.
    Rule {
        pattern: r#"(?i)\b([a-z0-9_.-]*(?:token|secret|password|passwd|api_?key|access_?key|private_?key|app_key|client_?secret))(\\?["']?\s*[=:]\s*\\?["']?)([^\s"'\\&,;}<>]{6,})"#,
        replacement: "$1$2[secret]",
    },
    // The Kitchen's pairing links (`/pair#token=..`, `t3code://pair?token=..`) and any URL that
    // carries a token or code in its query or fragment.
    Rule {
        pattern: r#"(?i)([?#&](?:token|code|key|access_token|refresh_token)=)[^&\s"'\\<>]+"#,
        replacement: "$1[secret]",
    },
    // `Authorization: Bearer ..` and `Basic ..`, in a header or a curl line.
    Rule {
        pattern: r"(?i)\b(bearer|basic)(\s+)[A-Za-z0-9._~+/=-]{16,}",
        replacement: "$1$2[secret]",
    },
    // GitHub: personal, OAuth, user-to-server, server-to-server and refresh tokens. No word
    // boundary in front: the prefixes are rare enough, and a token glued to a word is still one.
    Rule {
        pattern: r"(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})",
        replacement: SECRET,
    },
    // Model providers: Anthropic and OpenAI (`sk-..`), Google (`AIza..`), xAI, Hugging Face.
    Rule {
        pattern: r"\b(?:sk-[A-Za-z0-9_-]{20,}|AIza[0-9A-Za-z_-]{30,}|xai-[A-Za-z0-9]{20,}|hf_[A-Za-z0-9]{20,})",
        replacement: SECRET,
    },
    // Others a Box is likely to hold: 1Password service accounts, Slack, AWS access key ids.
    Rule {
        pattern: r"\b(?:ops_[A-Za-z0-9_-]{20,}|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})",
        replacement: SECRET,
    },
    // A JSON web token, and the Kitchen's own encrypted values (`APP_KEY` encryption is base64
    // JSON, so it starts `eyJ` too).
    Rule {
        pattern: r"\beyJ[A-Za-z0-9_+/=.-]{30,}",
        replacement: SECRET,
    },
    // A Laravel key (`APP_KEY=base64:..`) written without its name.
    Rule {
        pattern: r"\bbase64:[A-Za-z0-9+/]{40,}={0,2}",
        replacement: SECRET,
    },
    // Private IPv4: 10/8, 172.16/12, 192.168/16, the shared range 100.64/10 that Tailscale uses,
    // and link-local 169.254/16.
    Rule {
        pattern: r"\b(?:10(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}|172\.(?:1[6-9]|2\d|3[01])(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){2}|192\.168(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){2}|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){2}|169\.254(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){2})\b",
        replacement: "[private address]",
    },
    // Private IPv6: unique local fc00::/7 (Tailscale's fd7a:115c:a1e0::/48 among them) and
    // link-local fe80::/10.
    Rule {
        pattern: r"(?i)\b(?:f[cd][0-9a-f]{2}|fe[89ab][0-9a-f]):(?:[0-9a-f]{0,4}:){1,6}[0-9a-f]{0,4}",
        replacement: "[private address]",
    },
];

static COMPILED: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    RULES
        .iter()
        .map(|rule| {
            (
                Regex::new(rule.pattern).expect("a redaction rule compiles"),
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
