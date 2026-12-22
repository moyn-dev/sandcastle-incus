//! What one command line does, for an insight. A line tells how its tests ended only in one shape:
//! `cd dir && VAR=x wrapper runner args | tail`, with commands before it joined by `&&` and nothing
//! after it but `tail`, `tee` and `cat`. No other line is interpreted
//! (`docs/session-insights.md`, "Tested").

use super::runners::{self, Runner, is_harmless, mentions_tests, unwrapped};
use super::shell::{self, Command, Then};
use super::tools::Output;

/// What a call does to the outcome of a session, once it succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Commit,
    Push,
    PullCreate,
    PullMerge,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    /// The test run it is, when it has the one shape that can tell how the run ended.
    pub test: Option<Test>,
    /// A test may have run, and the line cannot tell how it ended.
    pub may_test: bool,
    /// It certainly ran no test.
    pub no_test: bool,
    /// It applies a patch of Codex's to files.
    pub patches: bool,
    pub outcomes: Vec<Outcome>,
    /// The file whose end is all it shows.
    pub shows: Option<String>,
}

/// A test run whose end its line can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Test {
    runner: Runner,
    /// Its options leave no doubt that it runs tests.
    plain: bool,
    /// The line's exit code is the runner's when it is 0.
    success_is_its_own: bool,
    /// And when it is not.
    failure_is_its_own: bool,
    /// A passing summary is this run's, and a failure would show after it.
    pass_shows: bool,
    /// A failing summary is this run's.
    failure_shows: bool,
    /// Where its output is written.
    pub files: Vec<String>,
}

impl Line {
    pub fn of(text: &str) -> Self {
        let line = read(text);
        let harmless = |command: &Command| is_harmless(&command.words);
        let known = !line.commands.is_empty() && line.commands.iter().all(harmless);
        let mentions = mentions_tests(text);
        let test = Test::of(&line);

        Self {
            may_test: test.is_none() && mentions && !known,
            no_test: known && !mentions && !line.doubtful,
            test,
            patches: line
                .commands
                .iter()
                .any(|command| command.words.first().is_some_and(|word| word == "apply_patch")),
            outcomes: line.commands.iter().filter_map(outcome).collect(),
            shows: match &line.commands[..] {
                [only] if !line.doubtful => match shows_end(only) {
                    Some([file]) => Some(file.clone()),
                    _ => None,
                },
                _ => None,
            },
        }
    }
}

/// The commands of a line. A line that is only `bash -lc '..'`, as Codex runs every one, is the
/// line inside.
fn read(text: &str) -> shell::Line {
    let is_shell = |word: &str| matches!(word.rsplit('/').next(), Some("bash" | "sh" | "zsh"));
    // Codex's list of words, joined, has lost the quotes around the last one.
    let mut words = text.splitn(3, ' ');
    if let (Some(shell), Some("-lc" | "-c"), Some(script)) = (words.next(), words.next(), words.next())
        && is_shell(shell)
        && !script.starts_with(['\'', '"', '$', ' '])
    {
        return shell::read(script);
    }
    let line = shell::read(text);
    match &line.commands[..] {
        [Command { words, redirects, .. }] if !line.doubtful && redirects.is_empty() => match &words[..] {
            [shell, option, script] if is_shell(shell) && matches!(option.as_str(), "-lc" | "-c") => {
                shell::read(script)
            }
            _ => line,
        },
        _ => line,
    }
}

/// The files of a `tail` or `cat` that shows the end of what it reads, or all of it.
fn shows_end(command: &Command) -> Option<&[String]> {
    let digits = |word: &str| !word.is_empty() && word.bytes().all(|c| c.is_ascii_digit());
    let (name, mut rest) = command.words.split_first()?;
    if name == "tail" {
        while let Some((option, after)) = rest.split_first().filter(|(word, _)| word.starts_with('-')) {
            rest = match option.as_str() {
                "-n" | "-c" => after.split_first().filter(|(count, _)| digits(count))?.1,
                _ => {
                    let count = option.trim_start_matches("--lines=").trim_start_matches("-n");
                    digits(count.trim_start_matches('-')).then_some(after)?
                }
            };
        }
    }

    (matches!(name.as_str(), "tail" | "cat") && !rest.iter().any(|word| word.starts_with(['-', '+']))).then_some(rest)
}

/// Commands that print nothing a runner could, so what the line prints is the runner's.
fn is_quiet(command: &Command) -> bool {
    match command.words.first().map(String::as_str) {
        None | Some("cd" | "pushd" | "export" | "mkdir" | "rm" | "touch" | "sleep" | "true" | "source" | ".") => true,
        Some(_) => command.words.iter().all(|word| word.contains('=')),
    }
}

/// Commands that change what the shell does with the ones after them.
fn changes_the_shell(command: &Command) -> bool {
    match command.words.first().map(String::as_str) {
        Some("source" | ".") => !command.words.get(1).is_some_and(|file| file.ends_with("bin/activate")),
        Some(word) => [
            "alias", "break", "builtin", "continue", "enable", "eval", "exec", "exit", "return", "set", "shopt",
            "trap", "unalias",
        ]
        .contains(&word),
        None => false,
    }
}

impl Test {
    fn of(line: &shell::Line) -> Option<Self> {
        let at = line.commands.iter().position(|command| command.then != Then::And)?;
        let (before, rest) = line.commands.split_at(at);
        let (run, filters) = rest.split_first()?;
        if line.doubtful || rest.last()?.then != Then::End || before.iter().any(changes_the_shell) {
            return None;
        }
        // From here on, only a pipe can join two commands.
        if rest[..rest.len() - 1].iter().any(|command| command.then != Then::Pipe) {
            return None;
        }
        let mut files: Vec<String> = Vec::new();
        for filter in filters {
            if filter.words.first()? == "tee" {
                files.extend(filter.words[1..].iter().filter(|word| !word.starts_with('-')).cloned());
            } else if !shows_end(filter)?.is_empty() {
                return None;
            }
        }
        let command = unwrapped(&run.words)?;
        let (runner, plain) = runners::runner(command.words)?;
        let starts = |command: &Command| {
            unwrapped(&command.words).is_some_and(|command| runners::runner(command.words).is_some())
        };
        let shown = run
            .redirects
            .iter()
            .all(|redirect| redirect == "2>&1" || redirect == "</dev/null");
        files.extend(
            run.redirects
                .iter()
                .filter(|redirect| !redirect.starts_with("2>"))
                .filter_map(|redirect| redirect.split_once('>'))
                .map(|(_, file)| file.trim_start_matches('>').to_owned()),
        );
        let quiet = before.iter().all(is_quiet);

        Some(Self {
            runner,
            plain,
            success_is_its_own: filters.is_empty(),
            failure_is_its_own: filters.is_empty() && quiet,
            pass_shows: shown && quiet && !command.timed && !runner.is_project(),
            failure_shows: !runner.is_project()
                && before
                    .iter()
                    .all(|command| is_quiet(command) || starts(command) || builds(command)),
            files,
        })
    }

    /// Whether the tests passed, from the end of their call. `None` when it does not settle it.
    pub fn passed(&self, output: &Output) -> Option<bool> {
        let said = output.report.says(self.runner);
        match output.exit {
            Some(0) if self.success_is_its_own => {
                let ran = (self.plain && !output.report.nothing_ran) || self.says_passed(output);
                (output.succeeded() && said != Some(false) && ran).then_some(true)
            }
            Some(1..=123) if self.failure_is_its_own && output.report.ran(self.runner) => Some(false),
            _ => self.shown(output),
        }
    }

    /// Whether the tests passed, as the end of their output says, once the run is over and well.
    pub fn shown(&self, output: &Output) -> Option<bool> {
        if self.failure_shows && output.report.says(self.runner) == Some(false) {
            return Some(false);
        }

        (output.succeeded() && self.says_passed(output)).then_some(true)
    }

    fn says_passed(&self, output: &Output) -> bool {
        self.pass_shows && !output.cut && !output.report.error && output.report.says(self.runner) == Some(true)
    }
}

/// `cargo fmt`, `go build`: what they print is no runner's summary.
fn builds(command: &Command) -> bool {
    command
        .words
        .first()
        .is_some_and(|word| matches!(word.as_str(), "cargo" | "go" | "npm" | "pnpm" | "yarn" | "bun"))
}

/// What a command does to the outcome: `git commit`, `git push`, `gh pr create`, `gh pr merge`.
/// `--auto` only arms a merge.
fn outcome(command: &Command) -> Option<Outcome> {
    let words = unwrapped(&command.words).map_or(&command.words[..], |command| command.words);
    let (name, rest) = words.split_first()?;
    let has = |flags: &[&str]| {
        rest.iter().any(|word| {
            let (flag, value) = word.split_once('=').unwrap_or((word, "true"));
            flags.contains(&flag) && value != "false"
        })
    };
    match name.rsplit('/').next()? {
        "git" => {
            let mut words = rest.iter();
            let sub = loop {
                match words.next()?.as_str() {
                    "-C" | "-c" | "--git-dir" | "--work-tree" | "--exec-path" | "--namespace" => {
                        words.next();
                    }
                    word if word.starts_with('-') => {}
                    word => break word,
                }
            };
            match sub {
                "commit" => (!has(&["--dry-run", "--help"])).then_some(Outcome::Commit),
                "push" => (!has(&["--dry-run", "-n", "--help"])).then_some(Outcome::Push),
                _ => None,
            }
        }
        "gh" => {
            let mut words = rest.iter().skip_while(|word| *word != "pr").skip(1);
            match words.find(|word| !word.starts_with('-'))?.as_str() {
                "create" | "new" => (!has(&["--dry-run", "--help", "--web", "-w"])).then_some(Outcome::PullCreate),
                "merge" => (!has(&["--auto", "--disable-auto", "--help"])).then_some(Outcome::PullMerge),
                _ => None,
            }
        }
        _ => None,
    }
}
