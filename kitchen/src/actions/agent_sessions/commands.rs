//! What one command line does, for an insight. No line is interpreted (`docs/session-insights.md`,
//! "Tested"). A line without an unusual construct can tell three things of a runner in it: that it
//! certainly ran, when nothing before it could keep it from starting; that its tests passed, when it is
//! the line's last command; and that they failed, when what is printed is its own.

use std::ops::Range;

use super::edits::{self, Place, Writes, written_by};
use super::runners::{self, Report, Runner, after_assignments, is_harmless, mentions_tests, unwrapped};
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
    /// Its test run, when it can tell something of it.
    pub test: Option<Test>,
    /// A test may have run, and the line can tell nothing of it.
    pub may_test: bool,
    /// It certainly ran no test.
    pub no_test: bool,
    /// It applies a patch of Codex's to files.
    pub patches: bool,
    /// What it likely writes before its test run, or at all without one, and what after it.
    pub before: Writes,
    pub after: Writes,
    pub outcomes: Vec<Outcome>,
    /// The file whose end is all it shows.
    pub shows: Option<String>,
}

/// A runner in a line without an unusual construct.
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
    /// A failing summary in a file it writes is this run's.
    failure_reads: bool,
    /// All that the line prints is this run's, or no summary.
    pub own_output: bool,
    /// The first runner that nothing could keep from starting.
    certain: Option<Certain>,
    /// Where its output is written.
    pub files: Vec<String>,
    /// Where it runs, and the paths it is given.
    pub places: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Certain {
    runner: Runner,
    plain: bool,
    /// All before it is done at once, so it had started when something stopped the line.
    instant: bool,
    /// It starts only when the `cd` or the like before it worked. That it did not would be printed.
    hindered: bool,
    /// Nothing but its pipe comes after it.
    last: bool,
}

impl Line {
    pub fn of(text: &str) -> Self {
        let line = read(text);
        let harmless = |command: &Command| is_harmless(&command.words);
        let known = !line.commands.is_empty() && line.commands.iter().all(harmless);
        let mentions = mentions_tests(text);
        let found = Test::of(&line);
        let (before, after) = match &found {
            // What the run itself writes is its output.
            Some((_, run)) => (&line.commands[..run.start], &line.commands[run.end..]),
            None => (&line.commands[..], &[][..]),
        };
        let mut place = Place::default();
        let mut before = edits::writes(&line, before, &mut place);
        let after = edits::writes(&line, after, &mut place);
        before.anything |= line.commands.is_empty() && !text.trim().is_empty();
        let test = found.map(|(test, _)| test);

        Self {
            before,
            after,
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
        None
        | Some("cd" | "pushd" | "export" | "mkdir" | "rm" | "set" | "touch" | "sleep" | "true" | "source" | ".") => {
            true
        }
        Some(_) => command.words.iter().all(|word| word.contains('=')),
    }
}

/// Commands after which nothing is known of the ones that follow, `set` aside.
fn changes_the_shell(command: &Command) -> bool {
    match command.words.first().map(String::as_str) {
        Some("source" | ".") => !command.words.get(1).is_some_and(|file| file.ends_with("bin/activate")),
        Some(word) => [
            "alias", "break", "builtin", "continue", "enable", "eval", "exec", "exit", "hash", "return", "shopt",
            "trap", "unalias",
        ]
        .contains(&word),
        None => false,
    }
}

/// What a `set` makes of a failure after it: whether the line ends there. `None` for an option that
/// may do something else, such as run nothing.
fn set_ends_at_a_failure(words: &[String]) -> Option<bool> {
    let mut ends = false;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let named = word.len() < 12 && word.starts_with(['-', '+']) && word.ends_with('o');
        let letters = word.strip_prefix(['-', '+'])?.trim_end_matches('o');
        if letters.is_empty() && !named || !letters.chars().all(|c| "euxE".contains(c)) {
            return None;
        }
        ends |= letters.contains(['e', 'u']);
        if named {
            match words.next()?.as_str() {
                "errexit" | "nounset" => ends = true,
                "pipefail" | "xtrace" => {}
                _ => return None,
            }
        }
    }

    Some(ends)
}

/// Commands that are done at once and print it when they fail.
fn is_sure(command: &Command) -> bool {
    const SURE: [&str; 9] = ["cd", "pushd", "export", "set", "echo", "printf", "mkdir", "true", ":"];

    command.redirects.is_empty()
        && after_assignments(&command.words)
            .first()
            .is_none_or(|word| SURE.contains(&word.as_str()))
}

/// The operands of a command that lets the lines of its input through, or a part of each. `None` for
/// any other command.
fn passes_lines(command: &Command) -> Option<Vec<&String>> {
    let (name, rest) = command.words.split_first()?;
    let is_number = |word: &str| word.bytes().all(|c| c.is_ascii_digit());
    let operands = rest.iter().filter(|word| !word.starts_with('-') && !is_number(word));
    match name.as_str() {
        "grep" | "egrep" | "fgrep" => {
            let known = |word: &&String| word.chars().all(|c| "-nEiAaBCcohqvFwsm0123456789".contains(c));
            let plain = rest
                .iter()
                .filter(|word| word.starts_with('-'))
                .all(|word| known(&word));
            plain.then(|| operands.skip(1).collect())
        }
        "tail" | "head" | "cat" | "sort" | "uniq" | "wc" => Some(operands.collect()),
        "cut" => rest.iter().all(|word| word.starts_with('-')).then(Vec::new),
        _ => None,
    }
}

/// The runner a command starts.
fn runner_of(command: &Command) -> Option<(Runner, bool)> {
    runners::runner(unwrapped(&command.words)?.words)
}

impl Test {
    /// The line's last runner that it can tell something of, and where it and its pipe stand.
    fn of(line: &shell::Line) -> Option<(Self, Range<usize>)> {
        if line.doubtful {
            return None;
        }
        let commands = &line.commands;
        // Nothing is known of what follows; or only that it may not start, since the line ends at a failure
        // and a command before it may have failed.
        let (mut broken, mut doubted, mut strict) = (false, false, false);
        let mut instant = true;
        // The `&&` chain a command stands in: where it starts, and whether all before it is sure.
        let (mut chain, mut chain_is_sure) = (0, true);
        let mut certain = None;
        let mut run = None;
        // The last command before the chain that may have run tests too.
        let mut other = None;
        let mut others: Vec<usize> = Vec::new();
        for (at, command) in commands.iter().enumerate() {
            let piped_into = at > 0 && commands[at - 1].then == Then::Pipe;
            let end = at
                + commands[at..]
                    .iter()
                    .take_while(|command| command.then == Then::Pipe)
                    .count()
                + 1;
            let is_last = end >= commands.len() && commands[commands.len() - 1].then == Then::End;
            if let Some((runner, plain)) = runner_of(command).filter(|_| !piped_into && !broken) {
                let starts = chain_is_sure && !doubted;
                if starts && certain.is_none() {
                    certain = Some(Certain {
                        runner,
                        plain,
                        instant,
                        hindered: strict || chain < at,
                        last: is_last,
                    });
                }
                if starts || is_last {
                    run = Some((at..end.min(commands.len()), runner, plain, is_last, chain));
                }
            }
            if runner_of(command).is_some()
                || (!is_harmless(&command.words) && mentions_tests(&command.words.join(" ")))
            {
                others.push(at);
            }
            let sure = is_sure(command);
            instant &= sure;
            doubted |= strict && !sure;
            broken |= changes_the_shell(command) || command.then == Then::Background;
            if command.words.first().is_some_and(|word| word == "set") {
                match set_ends_at_a_failure(&command.words[1..]) {
                    Some(ends) => strict |= ends,
                    None => broken = true,
                }
            }
            match command.then {
                Then::Next => (chain, chain_is_sure) = (at + 1, true),
                _ => chain_is_sure &= sure,
            }
            if at + 1 == commands.len() {
                other = run.as_ref().and_then(|(run, .., chain)| {
                    others.iter().copied().find(|other| {
                        let passed = (*chain..run.start).contains(other) && commands[*other].then == Then::And;
                        *other != run.start && !passed
                    })
                });
            }
        }
        let (run, runner, plain, is_last, _) = run?;
        let command = &commands[run.start];
        let inner = unwrapped(&command.words)?;
        let filters = &commands[run.start + 1..run.end];

        let mut files: Vec<String> = Vec::new();
        for filter in filters
            .iter()
            .filter(|filter| filter.words.first().is_some_and(|word| word == "tee"))
        {
            let adds = filter.words.iter().any(|word| word.starts_with('-'));
            files.extend(filter.words[1..].iter().filter(|_| !adds).cloned());
        }
        files.extend(
            command
                .redirects
                .iter()
                .filter(|redirect| !redirect.starts_with("2>"))
                .filter_map(|redirect| written_by(redirect))
                .filter(|(_, adds)| !adds)
                .map(|(file, _)| file.to_owned()),
        );
        let mut place = Place::default();
        commands[..run.start].iter().for_each(|command| place.follow(command));
        let mut places: Vec<String> = place.0.into_iter().collect();
        places.extend(inner.words[1..].iter().filter_map(|word| {
            let value = word.split_once('=').map_or(word.as_str(), |(_, value)| value);
            value.starts_with(['/', '~']).then(|| value.to_owned())
        }));

        let shows_the_end = filters.iter().all(|filter| {
            filter.words.first().is_some_and(|word| word == "tee")
                || shows_end(filter).is_some_and(<[String]>::is_empty)
        });
        let shown = command
            .redirects
            .iter()
            .all(|redirect| redirect == "2>&1" || redirect == "</dev/null");
        let quiet = commands[..run.start].iter().all(is_quiet);
        // Tests may print any line when nothing holds it back.
        let prints = inner
            .words
            .iter()
            .any(|word| word.contains("nocapture") || word.contains("no-capture") || word == "--show-output");
        let readable = !runner.is_project() && !prints && other.is_none();
        let own_output = commands.iter().enumerate().all(|(at, command)| {
            let piped = at > 0 && commands[at - 1].then == Then::Pipe;
            let is_run = run.contains(&at);
            at == run.start
                || (is_run && command.words.first().is_some_and(|word| word == "tee"))
                || (!is_run
                    && (is_quiet(command)
                        || (is_sure(command) && !Report::of(&command.words.join(" ")).is_of_tests())
                        || (at < run.start && runner_of(command).is_some())
                        || builds(command)))
                || passes_lines(command).is_some_and(|read| {
                    if piped {
                        read.is_empty()
                    } else {
                        at > run.start && !read.is_empty() && read.iter().all(|file| files.contains(file))
                    }
                })
        });

        Some((
            Self {
                runner,
                plain,
                success_is_its_own: is_last && filters.is_empty() && other.is_none(),
                failure_is_its_own: is_last && filters.is_empty() && quiet,
                pass_shows: is_last && shows_the_end && shown && quiet && !inner.timed && readable,
                failure_reads: readable,
                own_output,
                certain,
                files,
                places,
            },
            run,
        ))
    }

    /// Whether the tests passed, from the end of their call. `None` when it does not settle it.
    pub fn passed(&self, output: &Output) -> Option<bool> {
        let said = output.report.says(self.runner);
        match output.exit {
            Some(0) if self.success_is_its_own && !output.report.lost => {
                let ran = (self.plain && !output.report.nothing_ran) || self.says_passed(output);
                (output.succeeded() && said != Some(false) && ran).then_some(true)
            }
            Some(1..=123) if self.failure_is_its_own && output.report.ran(self.runner) => Some(false),
            _ => self.shown(output, self.own_output),
        }
    }

    /// Whether the tests passed, as a text that shows the end of their output says, once the run is
    /// over. `own`: nothing else can have written a summary in it.
    pub fn shown(&self, output: &Output, own: bool) -> Option<bool> {
        if own && self.failure_reads && output.report.says(self.runner) == Some(false) {
            return Some(false);
        }

        (output.succeeded() && self.says_passed(output)).then_some(true)
    }

    fn says_passed(&self, output: &Output) -> bool {
        self.pass_shows
            && !output.cut
            && !output.report.error
            && !output.report.lost
            && output.report.says(self.runner) == Some(true)
    }

    /// Whether a runner certainly ran, from the end of its call or from word that it still runs. `seen`:
    /// all that the line printed until then is in `output`.
    pub fn ran(&self, output: &Output, seen: bool) -> bool {
        let Some(certain) = &self.certain else { return false };
        if self.own_output && output.report.ran(certain.runner) {
            return true;
        }
        let over = !output.running && !output.stopped && output.exit.is_none_or(|code| code < 124);
        // Without a word of a `cd` that failed, only an end that needs it to have worked says so.
        let arrived = !certain.hindered
            || (seen && !output.running && !output.cut && (output.chars > 0 || output.exit == Some(0)))
            || (certain.last && output.exit == Some(0));

        certain.plain
            && output.began
            && !matches!(output.exit, Some(126 | 127))
            && !output.report.doubts_a_run()
            && (certain.instant || over)
            && arrived
    }

    /// Whether what a later look at its output shows takes away that it ran.
    pub fn denies_a_run(&self, output: &Output) -> bool {
        output.report.doubts_a_run() && !output.report.ran(self.runner)
    }
}

/// `cargo fmt`, `go build`: what they print is no runner's summary.
fn builds(command: &Command) -> bool {
    command
        .words
        .first()
        .is_some_and(|word| matches!(word.as_str(), "cargo" | "go" | "npm" | "pnpm" | "yarn" | "bun"))
        && is_harmless(&command.words)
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
