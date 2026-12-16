use std::fmt::Write as _;

/// What `box.sh secrets` reads on stdin: `KEY=value` lines the Box sources as bash
/// (`images/box/README.md`). The values are secrets: they go to the Box's stdin and nowhere else.
#[derive(Default)]
pub struct BoxSecrets {
    lines: Vec<(String, String)>,
    secret: Vec<String>,
}

impl BoxSecrets {
    /// A secret for the Box.
    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        let quoted = bash_quote(&value);
        if quoted != value {
            self.secret.push(quoted);
        }
        self.secret.push(value.clone());
        self.lines.push((name.to_owned(), value));
    }

    /// Another value for a name that has one, in the place of the earlier line, so the Box reads
    /// the name once. The earlier value stays on the redaction list: it reaches no Box, and a
    /// log that never shows it loses nothing.
    pub fn set_instead(&mut self, name: &str, value: impl Into<String>) {
        let at = self.lines.iter().position(|(known, _)| known == name);
        self.set(name, value);
        if let Some(at) = at {
            self.lines.swap_remove(at);
        }
    }

    /// [`Self::set_instead`] for a setting that is no secret.
    pub fn tell_instead(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.lines.iter_mut().find(|(known, _)| known == name) {
            Some(line) => line.1 = value,
            None => self.tell(name, value),
        }
    }

    /// A setting that travels with the secrets and is none itself, so the log may show it.
    pub fn tell(&mut self, name: &str, value: impl Into<String>) {
        self.lines.push((name.to_owned(), value.into()));
    }

    /// The secrets, as they are and as they stand on stdin, for the job's log to redact should a
    /// tool on the Box echo one.
    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.secret.iter().map(String::as_str)
    }

    pub fn stdin(&self) -> String {
        let mut stdin = String::new();
        for (name, value) in &self.lines {
            writeln!(stdin, "{name}={}", bash_quote(value)).unwrap();
        }

        stdin
    }
}

/// One bash word on one line that expands to `value`. `box.sh secrets` splits its stdin by line,
/// so a newline in a value must not be a newline in the word.
fn bash_quote(value: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./:@%+=,".contains(c);
    if !value.is_empty() && value.chars().all(plain) {
        return value.to_owned();
    }
    if !value.chars().any(|c| c.is_control()) {
        return format!("'{}'", value.replace('\'', r"'\''"));
    }

    let mut quoted = String::from("$'");
    for c in value.chars() {
        match c {
            '\'' => quoted.push_str(r"\'"),
            '\\' => quoted.push_str(r"\\"),
            '\n' => quoted.push_str(r"\n"),
            '\r' => quoted.push_str(r"\r"),
            '\t' => quoted.push_str(r"\t"),
            c if c.is_control() => write!(quoted, r"\u{:04x}", c as u32).unwrap(),
            c => quoted.push(c),
        }
    }
    quoted.push('\'');

    quoted
}

#[cfg(test)]
mod tests {
    use super::{BoxSecrets, bash_quote};
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    #[test]
    fn a_quoted_value_is_one_line_that_bash_reads_back() {
        assert_eq!(bash_quote("ghu_abcDEF123"), "ghu_abcDEF123");
        assert_eq!(bash_quote(""), "''");
        assert_eq!(bash_quote("a b$c"), "'a b$c'");
        assert_eq!(bash_quote("it's"), r"'it'\''s'");
        assert_eq!(bash_quote("two\nlines"), r"$'two\nlines'");
        assert_eq!(
            bash_quote(r#"simulated:{"login":"bob"}"#),
            r#"'simulated:{"login":"bob"}'"#
        );
    }

    /// An infra repository's Incus client certificate and key are PEM, several lines each
    /// (`images/box/README.md`, "An infra Box"). They reach the Box's shells byte for byte.
    #[test]
    fn a_pem_value_survives_box_sh_secrets() {
        // box.sh secrets takes its lock with flock, which macOS lacks; images/boxtest skips the same way.
        if Command::new("flock").arg("-V").output().is_err() {
            eprintln!("skipped: flock not found on PATH");
            return;
        }
        let key = "-----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIBx+/aZ'9$HOME`x`\\n\n-----END EC PRIVATE KEY-----\n";
        let mut secrets = BoxSecrets::default();
        secrets.set("INCUS_CLIENT_KEY", key);
        secrets.tell("AFTER", "next-line");

        let home = std::env::temp_dir().join(format!("kitchen-pem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".kitchen-setup")).unwrap();
        let box_sh = concat!(env!("CARGO_MANIFEST_DIR"), "/../images/box/box.sh");
        let mut written = Command::new("bash")
            .args([box_sh, "secrets"])
            .env("HOME", &home)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        written
            .stdin
            .take()
            .unwrap()
            .write_all(secrets.stdin().as_bytes())
            .unwrap();
        assert!(written.wait().unwrap().success());

        let read = Command::new("bash")
            .args([
                "-c",
                r#"set -a; . "$HOME/.kitchen-setup/env"; printf '%s|%s' "$INCUS_CLIENT_KEY" "$AFTER""#,
            ])
            .env("HOME", &home)
            .output()
            .unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(String::from_utf8(read.stdout).unwrap(), format!("{key}|next-line"));
    }
}
