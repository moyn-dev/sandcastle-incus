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
    use super::bash_quote;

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
}
