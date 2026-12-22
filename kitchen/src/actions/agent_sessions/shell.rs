//! A command line cut into its simple commands: words, quotes, heredocs, redirections and the
//! operators between. It interprets nothing else. A construct that decides which commands run or
//! what the line's exit code says (`if`, `!`, `||`, `( )`, `$( )`, a loop) makes the line
//! [`doubtful`](Line::doubtful); its commands are still told apart. The text is a Box's, so this is
//! one loop over it with its own stack: no recursion, and time linear in its length.

/// How deep `( )` and `$( )` may nest, and how many commands and bytes a line may have. A line past a
/// limit has no commands and is doubtful.
const DEPTH: usize = 64;
const COMMANDS: usize = 1_000;
const BYTES: usize = 256 << 10;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Line {
    /// In the order they end; one inside another's word comes before it.
    pub commands: Vec<Command>,
    /// Not known which of its commands ran, or how the exit code came about.
    pub doubtful: bool,
    /// What stands in its heredocs.
    pub texts: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Command {
    /// Its words without their quotes. A substitution is `$()`, a variable as it is written.
    pub words: Vec<String>,
    /// `2>&1`, `>file`; a heredoc is `<<`, or `<<'` when the shell expands nothing in it.
    pub redirects: Vec<String>,
    /// Which of the line's texts it reads.
    pub texts: Vec<usize>,
    pub then: Then,
    /// It stands in a substitution, a part of a later command's word.
    pub inside: bool,
}

/// What stands after a command.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    #[default]
    End,
    And,
    Or,
    Pipe,
    Background,
    /// `;` or a new line, with another command after it.
    Next,
}

/// Words that begin or continue a compound command.
const RESERVED: [&str; 20] = [
    "if", "then", "elif", "else", "fi", "for", "while", "until", "do", "done", "case", "esac", "select", "function",
    "coproc", "{", "}", "!", "[[", "((",
];

#[derive(Default)]
struct Word {
    text: Vec<u8>,
    quoted: bool,
}

struct Heredoc {
    end: String,
    tabs: bool,
    literal: bool,
    text: usize,
}

/// What a `(`, `$(` or backtick interrupted.
struct Open {
    close: u8,
    command: Command,
    word: Option<Word>,
    redirect: Option<String>,
    quotes: bool,
    first: usize,
    /// It is a substitution, a part of the word before it.
    in_word: bool,
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
    line: Line,
    command: Command,
    word: Option<Word>,
    /// A redirection whose word is still to come.
    redirect: Option<String>,
    /// Inside double quotes.
    quotes: bool,
    open: Vec<Open>,
    heredocs: Vec<Heredoc>,
}

pub fn read(text: &str) -> Line {
    if text.len() > BYTES {
        return Line {
            doubtful: true,
            ..Line::default()
        };
    }
    let mut reader = Reader {
        text: text.as_bytes(),
        at: 0,
        line: Line::default(),
        command: Command::default(),
        word: None,
        redirect: None,
        quotes: false,
        open: Vec::new(),
        heredocs: Vec::new(),
    };
    while reader.at < reader.text.len() {
        reader.step();
        if reader.open.len() > DEPTH || reader.line.commands.len() > COMMANDS {
            reader.quotes = true;
            break;
        }
    }
    reader.end_command(Then::Next);
    let mut line = reader.line;
    if reader.quotes || !reader.open.is_empty() {
        // Where its texts end is not known, so neither is what is a command.
        line.commands.clear();
        line.doubtful = true;
    }
    line.doubtful |= !reader.heredocs.is_empty();
    if let Some(last) = line.commands.last_mut().filter(|last| last.then == Then::Next) {
        last.then = Then::End;
    }

    line
}

impl Reader<'_> {
    fn starts(&self, text: &str) -> bool {
        self.text[self.at..].starts_with(text.as_bytes())
    }

    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_default()
    }

    fn put(&mut self, text: &[u8]) {
        self.word().text.extend_from_slice(text);
    }

    fn step(&mut self) {
        let c = self.text[self.at];
        let next = self.text.get(self.at + 1).copied();
        self.at += 1;
        match c {
            b'\\' => {
                self.at += 1;
                match next {
                    Some(b'\n') | None => {}
                    Some(next) if self.quotes && !b"\"\\$`".contains(&next) => self.put(&[c, next]),
                    Some(next) => self.put(&[next]),
                }
            }
            b'"' => {
                self.quotes = !self.quotes;
                self.word().quoted = true;
            }
            b'$' if next == Some(b'(') => {
                self.at += 1;
                self.open(b')', true);
            }
            b'`' => {
                self.line.doubtful = true;
                match self.open.last() {
                    Some(open) if open.close == b'`' && !self.quotes => self.close(),
                    _ => self.open(b'`', true),
                }
            }
            _ if self.quotes => self.put(&[c]),
            b'\'' => {
                self.word().quoted = true;
                let rest = &self.text[self.at..];
                match rest.iter().position(|c| *c == b'\'') {
                    Some(end) => {
                        self.put(&rest[..end]);
                        self.at += end + 1;
                    }
                    None => {
                        self.at = self.text.len();
                        self.quotes = true;
                    }
                }
            }
            b'$' if next == Some(b'\'') => self.line.doubtful = true,
            b' ' | b'\t' | b'\r' => self.end_word(),
            b'#' if self.word.is_none() => {
                while self.at < self.text.len() && self.text[self.at] != b'\n' {
                    self.at += 1;
                }
            }
            b'\n' => {
                self.end_command(Then::Next);
                self.skip_heredocs();
            }
            b';' => self.end_command(Then::Next),
            b'&' if next == Some(b'>') => {
                self.end_word();
                self.at += 1;
                self.redirect = Some("&>".to_owned());
            }
            b'&' if next == Some(b'&') => {
                self.at += 1;
                self.end_command(Then::And);
            }
            b'&' => self.end_command(Then::Background),
            b'|' if next == Some(b'|') => {
                self.at += 1;
                self.line.doubtful = true;
                self.end_command(Then::Or);
            }
            b'|' => {
                if next == Some(b'&') {
                    self.at += 1;
                    self.end_word();
                    self.command.redirects.push("2>&1".to_owned());
                }
                self.end_command(Then::Pipe);
            }
            b'(' => {
                self.line.doubtful = true;
                self.open(b')', false);
            }
            b')' => match self.open.last() {
                Some(open) if open.close == b')' => self.close(),
                _ => {
                    self.line.doubtful = true;
                    self.end_command(Then::Next);
                }
            },
            b'<' | b'>' => self.redirection(c),
            _ => self.put(&[c]),
        }
    }

    fn redirection(&mut self, c: u8) {
        let number = |word: &mut Word| !word.quoted && word.text.iter().all(u8::is_ascii_digit);
        let mut redirect = match self.word.take_if(number) {
            Some(from) => String::from_utf8_lossy(&from.text).into_owned(),
            None => {
                self.end_word();
                String::new()
            }
        };
        redirect.push(char::from(c));
        let more: &[&str] = if c == b'<' {
            &["<<", "<-", "<", "&", ">"]
        } else {
            &[">", "|", "&"]
        };
        if let Some(more) = more.iter().find(|more| self.starts(more)) {
            redirect.push_str(more);
            self.at += more.len();
        }
        self.redirect = Some(redirect);
    }

    fn open(&mut self, close: u8, in_word: bool) {
        self.open.push(Open {
            close,
            command: std::mem::take(&mut self.command),
            word: self.word.take(),
            redirect: self.redirect.take(),
            quotes: std::mem::take(&mut self.quotes),
            first: self.line.commands.len(),
            in_word,
        });
    }

    fn close(&mut self) {
        self.end_command(Then::Next);
        let Some(open) = self.open.pop() else { return };
        // `"$(cat <<'EOF' .. EOF)"` is how an agent writes a text of several lines.
        let is_text = matches!(&self.line.commands[open.first..], [Command { words, redirects, .. }]
            if words[..] == ["cat"] && redirects[..] == ["<<'"]);
        if is_text {
            self.line.commands.truncate(open.first);
        } else {
            self.line.doubtful = true;
        }
        self.command = open.command;
        self.word = open.word;
        self.redirect = open.redirect;
        self.quotes = open.quotes;
        if open.in_word {
            self.put(b"$()");
        }
    }

    fn end_word(&mut self) {
        let Some(word) = self.word.take() else { return };
        let text = String::from_utf8_lossy(&word.text).into_owned();
        match self.redirect.take() {
            Some(redirect) if matches!(redirect.as_str(), "<<" | "<<-") => {
                let mark = if word.quoted { "<<'" } else { "<<" };
                self.command.redirects.push(mark.to_owned());
                self.command.texts.push(self.line.texts.len());
                self.heredocs.push(Heredoc {
                    text: self.line.texts.len(),
                    end: text,
                    tabs: redirect == "<<-",
                    literal: word.quoted,
                });
                self.line.texts.push(String::new());
            }
            Some(redirect) => self.command.redirects.push(redirect + &text),
            None if self.command.words.is_empty() && !word.quoted && RESERVED.contains(&text.as_str()) => {
                self.line.doubtful = true;
                // What follows is no command but a name or a value: `for f in tests/*`.
                if matches!(text.as_str(), "for" | "select" | "case" | "function" | "[[") {
                    self.command.words.push(":".to_owned());
                }
            }
            None => self.command.words.push(text),
        }
    }

    fn end_command(&mut self, then: Then) {
        self.end_word();
        let command = std::mem::take(&mut self.command);
        if command.words.is_empty() && command.redirects.is_empty() {
            self.line.doubtful |= then != Then::Next;
        } else {
            let inside = self.open.iter().any(|open| open.in_word);
            self.line.commands.push(Command {
                then,
                inside,
                ..command
            });
        }
    }

    /// Passes over the texts of the heredocs whose line just ended.
    fn skip_heredocs(&mut self) {
        for heredoc in std::mem::take(&mut self.heredocs) {
            let mut ended = false;
            while !ended && self.at < self.text.len() {
                let rest = &self.text[self.at..];
                let length = rest.iter().position(|c| *c == b'\n').unwrap_or(rest.len());
                let line = String::from_utf8_lossy(&rest[..length]);
                self.at = (self.at + length + 1).min(self.text.len());
                let line = line.trim_end_matches('\r');
                ended = heredoc.end
                    == if heredoc.tabs {
                        line.trim_start_matches('\t')
                    } else {
                        line
                    };
                if !ended {
                    self.line.texts[heredoc.text].extend([line, "\n"]);
                }
                self.line.doubtful |= !heredoc.literal && (line.contains("$(") || line.contains('`'));
            }
            self.line.doubtful |= !ended;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::actions::agent_sessions::commands;

    /// The simple commands of a line, each as its words joined by a bar.
    fn commands_of(line: &str) -> (Vec<String>, bool) {
        let line = read(line);

        (
            line.commands.iter().map(|command| command.words.join("|")).collect(),
            line.doubtful,
        )
    }

    #[test]
    fn a_line_is_its_simple_commands() {
        for (line, expected) in [
            ("a 'b; c' \"d && e\" f\\ g", vec!["a|b; c|d && e|f g"]),
            ("a;b&&c|d|&e &f", vec!["a", "b", "c", "d", "e", "f"]),
            ("a 2>&1 >/tmp/x | b", vec!["a", "b"]),
            ("a # b; c\nd#e", vec!["a", "d#e"]),
            ("a <<E && b\nit's (text\nE\nc", vec!["a", "b", "c"]),
            ("a \"$(cat <<'E'\nit's \" $(b)\nE\n)\"; c", vec!["a|$()", "c"]),
            ("a \\\n  b &&\n c", vec!["a|b", "c"]),
            ("'if' a", vec!["if|a"]),
        ] {
            let expected: Vec<String> = expected.into_iter().map(str::to_owned).collect();
            assert_eq!(commands_of(line), (expected, false), "{line}");
        }
    }

    #[test]
    fn what_decides_which_commands_run_makes_a_line_doubtful() {
        for (line, expected) in [
            ("a || b", vec!["a", "b"]),
            ("if a; then b; fi", vec!["a", "b"]),
            ("! a", vec!["a"]),
            ("(a; b)", vec!["a", "b"]),
            ("for a in b; do c; done", vec![":|a|in|b", "c"]),
            ("a \"$(b \"c)\")\" d", vec!["b|c)", "a|$()|d"]),
            ("a `b c`", vec!["b|c", "a|$()"]),
            ("a <<E\n$(b)\nE", vec!["a"]),
            ("a <<E", vec!["a"]),
            ("diff <(a)", vec!["a", "diff"]),
            ("a 'b", vec![]),
            ("a \"$(b\"", vec![]),
        ] {
            let expected: Vec<String> = expected.into_iter().map(str::to_owned).collect();
            assert_eq!(commands_of(line), (expected, true), "{line}");
        }
    }

    /// A small generator, so a failure can be run again.
    fn random(seed: &mut u64) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;

        usize::try_from(*seed >> 33).unwrap()
    }

    #[test]
    fn no_line_panics_overflows_the_stack_or_takes_long() {
        const PARTS: [&str; 42] = [
            "cargo test;",
            "cd x&&",
            "python3 -",
            "open('a','w",
            "write(",
            ">>",
            "sed -i a ",
            "set -e;",
            "a",
            " ",
            "&&",
            "||",
            "|",
            "&",
            ";",
            "\n",
            "'",
            "\"",
            "`",
            "$(",
            "(",
            ")",
            "<<E\n",
            "<<'E'\n",
            "\nE\n",
            "<",
            ">",
            "\\",
            "#",
            "{",
            "}",
            "!",
            "if ",
            "fi",
            "$",
            "é",
            "cargo test",
            "| tail",
            "cat",
            ":",
            "env ",
            "bash -lc ",
        ];
        const LENGTH: usize = 1 << 20;
        let mut lines: Vec<String> = PARTS
            .iter()
            .flat_map(|part| [LENGTH, BYTES].map(|length| part.repeat(length / part.len())))
            .collect();
        lines.extend(
            [
                "a&&b||",
                "cat|",
                ":&&",
                "<<E ",
                "\"$(",
                "$(cat <<'E'\nE\n)",
                "f() ",
                "a='",
                "X=1 ",
                "env -u a ",
                "cargo test;",
                "cd x;",
                "cd x && ",
                "cat a > b;",
                "python3 -c 'open(' ",
                "open(a,",
            ]
            .into_iter()
            .flat_map(|part| [LENGTH, BYTES].map(|length| part.repeat(length / part.len()))),
        );
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        for round in 0..3_000 {
            let length = match round {
                0 => LENGTH,
                _ if round % 100 == 0 => BYTES - 100,
                _ => 200,
            };
            let mut line = String::new();
            while line.len() < length {
                line.push_str(PARTS[random(&mut seed) % PARTS.len()]);
            }
            lines.push(line);
        }
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let mut slowest = (Duration::ZERO, String::new());
                for line in &lines {
                    let time = || {
                        let start = Instant::now();
                        commands::Line::of(line);
                        start.elapsed()
                    };
                    let mut took = time();
                    if took > Duration::from_millis(500) {
                        // The machine may have been busy with something else.
                        took = took.min(time());
                    }
                    let shown: String = line.chars().take(40).collect();
                    assert!(
                        took < Duration::from_secs(1),
                        "{took:?} for {} bytes of {shown:?}",
                        line.len()
                    );
                    slowest = slowest.max((took, shown));
                }
                println!("{} lines, the slowest took {slowest:?}", lines.len());
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
