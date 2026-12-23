//! The tables of what a command is: the test runners and what each prints when it is done, the
//! programs that certainly run no test, and the wrappers that leave a command as it is. What no
//! table knows is not guessed: saying nothing of it is better than saying something wrong.

use std::sync::LazyLock;

use regex::Regex;

/// A test runner, by the summaries it can end with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runner(u32);

/// How each runner says that tests failed, and that all of them passed. One whose passing line does
/// not come last, or can stand beside a failure, has none here.
const SUMMARIES: [(&str, &str, Option<&str>); 18] = [
    (
        "cargo",
        r"^test result: FAILED|^error: (?:test|doctest) failed|^error: \d+ targets? failed|^\s*Summary \[.*\b[1-9]\d* (?:failed|timed out)",
        Some(r"^test result: ok\. [1-9]|^\s*Summary \[.*\b[1-9]\d* passed"),
    ),
    (
        "go",
        r"^\s*--- FAIL|^FAIL\s+\S+\s+[\d.]+s",
        Some(r"^ok\s+\S+\s+(?:[\d.]+s|\(cached\))(?:\s+coverage: .*)?$"),
    ),
    (
        "vitest",
        r"^\s*(?:Test Files|Tests)\s+[1-9]\d* failed|^\s*(?:Type )?Errors\s+[1-9]\d* error",
        Some(r"^\s*Test Files\s+\d+ passed"),
    ),
    (
        "jest",
        r"^\s*(?:Test Suites|Tests):\s+[1-9]\d* failed",
        Some(r"^Test Suites:\s+(?:\d+ skipped, )?\d+ passed"),
    ),
    ("mocha", r"^\s*[1-9]\d* failing\b", Some(r"^\s*[1-9]\d* passing\b")),
    (
        "node",
        r"^\s*(?:#|ℹ) (?:fail|cancelled) [1-9]",
        Some(r"^\s*(?:#|ℹ) pass [1-9]\d*\n(?s:.{0,60}?)^\s*(?:#|ℹ) fail 0$"),
    ),
    (
        "bun",
        r"^\s*[1-9]\d* fail$",
        Some(r"^\s*[1-9]\d* pass\n(?s:.{0,60}?)^\s*0 fail$"),
    ),
    ("playwright", r"^\s*[1-9]\d* (?:failed|interrupted)$", None),
    ("tsc", r"\berror TS\d+:", None),
    (
        "pytest",
        r"^=*\s*(?:\d+ [a-z]+, )*[1-9]\d* failed\b.* in \d|^=*\s*\d+ passed, .*\b[1-9]\d* errors?\b.* in \d",
        Some(r"^=*\s*(?:\d+ [a-z]+, )*[1-9]\d* passed\b.* in \d"),
    ),
    (
        "unittest",
        r"^FAILED \((?:failures|errors)=",
        Some(r"^Ran [1-9]\d* tests? in [\d.]+s\n\nOK\b"),
    ),
    (
        "phpunit",
        r"^(?:FAILURES|ERRORS)!$|^Tests: \d+, .*\b(?:Failures|Errors): [1-9]",
        Some(r"^OK \([1-9]\d* tests?, \d+ assertions?\)"),
    ),
    (
        "pest",
        r"^\s*Tests:\s+[1-9]\d* failed",
        Some(r"^\s*Tests:\s+(?:\d+ [a-z]+, )*[1-9]\d* passed \(\d+ assertions?\)"),
    ),
    (
        "rspec",
        r"^\d+ examples?, [1-9]\d* failures?",
        Some(r"^[1-9]\d* examples?, 0 failures(?:, \d+ pending)?$"),
    ),
    (
        "minitest",
        r"^\d+ (?:runs|tests), \d+ assertions, (?:[1-9]\d* failures|\d+ failures, [1-9]\d* errors)",
        Some(r"^[1-9]\d* (?:runs|tests), \d+ assertions, 0 failures, 0 errors"),
    ),
    (
        "counts",
        r"^(?:\d+ doctests?, )?\d+ tests?, [1-9]\d* failures?\b|^\d+% tests passed, [1-9]\d* tests? failed|^FAILED \| \d+ passed",
        None,
    ),
    ("dotnet", r"^\s*Failed!\s+- Failed:|^Test Run Failed", None),
    (
        "java",
        r"^\[ERROR\].*There are test failures|There were failing tests",
        None,
    ),
];

static READ: LazyLock<Vec<(Regex, Option<Regex>)>> = LazyLock::new(|| {
    let line = |pattern: &str| Regex::new(&format!("(?m){pattern}")).expect("a summary's pattern compiles");
    SUMMARIES
        .iter()
        .map(|(_, failed, passed)| (line(failed), passed.map(line)))
        .collect()
});

static NOISE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]|\r|(?m)^ *\d+(?:\t|→)").unwrap());
/// Tests started, whatever came of them.
static BEGAN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^running [1-9]\d* tests?$|^=== RUN|^collected [1-9]\d* items?|^Ran [1-9]\d* tests?").unwrap()
});
/// A runner had no test to run, or its summary counts none. Any word of it will do: it only takes an
/// answer away.
static NOTHING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?mi)(?-u:\b)no (?:tests?|examples|projects)(?-u:\b)|(?-u:\b)0 (?:tests?|test\(s\)|examples|runs|pass|passed|passing)(?-u:\b)|(?-u:\b)(?:tests|pass) 0$|(?-u:\b)no-source(?-u:\b)|^1\.\.0$|nothing to be done|is up to date",
    )
    .unwrap()
});
/// A runner did not start, or found nothing it could test.
static NEVER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?mi)\b(?:command )?not found\b|^\S*sh: |No module named|could not find `Cargo.toml`|is not running|No such container|Failed to spawn|missing script|No rule to make target|no such command|cannot find module|could not (?:determine|compile|read)|cannot connect to|no such file or directory|permission denied|^usage: |unbound variable|did not run",
    )
    .unwrap()
});
static FAILED_TESTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\Aerror: (?:(?:doc)?test|\d+ targets?) failed").unwrap());
/// The line did not go where it was sent, or is none.
static LOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)\b(?:cd|pushd|mkdir|export)(?::\d+)?: |syntax error|unexpected (?:EOF|end of file)").unwrap()
});
/// A runner, or the `make` or `npm` above it, stopped on something else than a test.
static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:error|Error|ERROR)\b|\*\*\*.*\b(?:Error|Stop)\b|^npm (?:ERR!|error)|ELIFECYCLE|coverage threshold|^(?:Killed|Terminated|Aborted)\b|^FAIL\b")
        .unwrap()
});

impl Runner {
    /// Runs what the project says: its exit code counts, never a summary inside it.
    const PROJECT: Self = Self(u32::MAX);

    fn of(name: &str) -> Self {
        SUMMARIES
            .iter()
            .position(|(known, ..)| *known == name)
            .map_or(Self::PROJECT, |index| Self(1 << index))
    }

    pub fn is_project(self) -> bool {
        self == Self::PROJECT
    }
}

/// What a text says of tests, without the text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    failed: u32,
    passed: u32,
    began: bool,
    /// No test ran, or something may have kept one from running.
    doubted: bool,
    pub lost: bool,
    pub nothing_ran: bool,
    pub error: bool,
}

impl Report {
    pub fn of(text: &str) -> Self {
        let text = NOISE.replace_all(text, "");
        let mut report = Self {
            began: BEGAN.is_match(&text),
            doubted: NEVER.is_match(&text)
                || ERROR.find_iter(&text).any(|error| {
                    // How cargo ends after tests that ran and failed.
                    !FAILED_TESTS.is_match(text[error.start()..].trim_start())
                }),
            lost: LOST.is_match(&text),
            error: ERROR.is_match(&text),
            ..Self::default()
        };
        for (index, (failed, passed)) in READ.iter().enumerate() {
            report.failed |= u32::from(failed.is_match(&text)) << index;
            report.passed |= u32::from(passed.as_ref().is_some_and(|passed| passed.is_match(&text))) << index;
        }
        report.nothing_ran = !report.is_of_tests() && NOTHING.is_match(&text);

        report
    }

    /// Whether the tests of `runner` passed, as its own summary says.
    pub fn says(&self, runner: Runner) -> Option<bool> {
        if self.failed & runner.0 != 0 {
            return Some(false);
        }

        (self.passed & runner.0 != 0).then_some(true)
    }

    /// Whether any runner's summary is in the text.
    pub fn is_of_tests(&self) -> bool {
        self.failed | self.passed != 0
    }

    /// Whether something in it says that no test ran, or may have kept one from running.
    pub fn doubts_a_run(&self) -> bool {
        self.doubted || self.lost || self.nothing_ran
    }

    /// Whether tests of `runner` ran at all.
    pub fn ran(&self, runner: Runner) -> bool {
        self.began || self.says(runner).is_some()
    }
}

/// What starts each runner. The first words that match count; global options may stand before them.
const RUNNERS: [(&str, &[&str], &str); 38] = [
    ("cargo", &["test"], "cargo"),
    ("cargo", &["t"], "cargo"),
    ("cargo", &["nextest", "run"], "cargo"),
    ("go", &["test"], "go"),
    ("vitest", &["run"], "vitest"),
    ("vitest", &["--run"], "vitest"),
    ("jest", &[], "jest"),
    ("mocha", &[], "mocha"),
    ("node", &["--test"], "node"),
    ("bun", &["test"], "bun"),
    ("playwright", &["test"], "playwright"),
    ("tsc", &[], "tsc"),
    ("vue-tsc", &[], "tsc"),
    ("svelte-check", &[], "project"),
    ("pytest", &[], "pytest"),
    ("py.test", &[], "pytest"),
    ("python", &["-m", "pytest"], "pytest"),
    ("python3", &["-m", "pytest"], "pytest"),
    ("python", &["-m", "unittest"], "unittest"),
    ("python3", &["-m", "unittest"], "unittest"),
    ("python", &["manage.py", "test"], "unittest"),
    ("python3", &["manage.py", "test"], "unittest"),
    ("phpunit", &[], "phpunit"),
    ("pest", &[], "pest"),
    ("php", &["artisan", "test"], "pest"),
    ("php", &["vendor/bin/phpunit"], "phpunit"),
    ("php", &["vendor/bin/pest"], "pest"),
    ("rspec", &[], "rspec"),
    ("rails", &["test"], "minitest"),
    ("rake", &["test"], "minitest"),
    ("ctest", &[], "counts"),
    ("bats", &[], "counts"),
    ("mix", &["test"], "counts"),
    ("deno", &["test"], "counts"),
    ("dotnet", &["test"], "dotnet"),
    ("mvn", &["test"], "java"),
    ("gradle", &["test"], "java"),
    ("gradlew", &["test"], "java"),
];

/// Options with which a runner still runs its tests. With any other one it is only known to have
/// run them when it says so: `--no-run`, `--list` and `--fixtures` end well too.
const PLAIN: &str = " --all --all-features --all-targets --bail --benches --bin --bins --build --ci --color --config \
    --coverage --doc --exact --example --examples --exclude --exitfirst --fail-fast --features --filter \
    --frozen --ignored --include-ignored --jobs --lib --locked --manifest-path --maxfail --no-capture --no-coverage \
    --no-default-features --no-fail-fast --nocapture --noEmit --offline --package --parallel --pretty --profile \
    --project --quiet --release --reporter --run --runInBand --silent --skip --stop-on-failure --target --tb --test \
    --test-threads --tests --verbose --workspace -count -cover -m -p -q -race -run -short -timeout -b ";

/// Programs that run no other program and no test.
const HARMLESS: &str = " [ apply_patch base64 basename bat cat cd chmod chown cksum cmp column comm cp curl cut date df \
    diff dig dirname dpkg du echo egrep export false fgrep file find fold free gawk getent gh git grep gunzip gzip head \
    hexdump host hostname id jq kill killall ln ls lsof md5sum mkdir mktemp mv nl nslookup od paste pgrep ping pkill \
    popd printf ps pushd pwd read readlink realpath rev rg rm rmdir rsync scp sed seq set sha256sum sleep sort split \
    sqlite3 ss stat strings tac tail tar tee test touch tr tree true type umask uname uniq unset unzip wait wc wget \
    which whoami xxd yq zcat zip zstd awk : ";

/// Subcommands of programs that can run tests, which do not.
const HARMLESS_SUBS: [(&str, &str); 8] = [
    (
        "cargo",
        " add b build c check clean clippy doc fetch fmt generate-lockfile metadata remove search tree update version ",
    ),
    ("go", " build env fmt get list mod version vet "),
    ("npm", " ci i install list ls outdated view "),
    ("pnpm", " add i install list ls outdated why "),
    ("yarn", " add install list why "),
    ("bun", " add install "),
    ("docker", " images inspect logs ps "),
    ("mise", " install ls trust use where which "),
];

/// Whether a word is in a list of words between blanks.
fn is_in(list: &str, word: &str) -> bool {
    // No listed word is longer, and a word can be as long as the line.
    word.len() < 24 && !word.contains(' ') && list.contains(&format!(" {word} "))
}

/// Whether a command certainly ran no test, as far as its program says.
pub fn is_harmless(words: &[String]) -> bool {
    let words = after_assignments(words);
    let Some((first, rest)) = words.split_first() else {
        return true;
    };
    let name = first
        .strip_prefix("/usr/bin/")
        .or_else(|| first.strip_prefix("/bin/"))
        .unwrap_or(first);
    let sub = rest.iter().find(|word| !word.starts_with(['-', '+']));

    is_in(HARMLESS, name)
        || (name == "command" && rest.first().is_some_and(|word| word == "-v"))
        || HARMLESS_SUBS
            .iter()
            .any(|(program, subs)| *program == name && sub.is_some_and(|sub| is_in(subs, sub)))
}

const TESTS: [&str; 6] = ["test", "tests", "check", "checks", "verify", "typecheck"];
/// Other words that a test, or a way to run one, is named by.
const HINTS: &str = " bats ci coverage ctest cypress e2e exec execdir insta integration jasmine jest minitest miri mocha \
    nox pest phpunit playwright qa rspec smoke spec specs system tarpaulin tox tsc validate verification vitest xargs ";
/// A task so named does something else with the tests, or looks at something else than the code.
const NO_RUN: &str = " build clean compile db deploy docker down fixtures gen generate health install list prepare \
    release seed setup start status stop up update updates version watch ";

/// Calls `each` with the words of a text: `kitchen:test`, `run-tests.sh` and `checkAll` have two or
/// three.
fn any_part(text: &str, mut each: impl FnMut(&str) -> bool) -> bool {
    let mut part = String::new();
    let mut lower = false;
    for c in text.chars().chain([' ']) {
        if !c.is_ascii_alphanumeric() || (c.is_ascii_uppercase() && lower) {
            if !part.is_empty() && each(&part) {
                return true;
            }
            part.clear();
        }
        lower = c.is_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            part.push(c.to_ascii_lowercase());
        }
    }

    false
}

/// Whether a text has a word that a test, a check or a runner is named by.
pub fn mentions_tests(text: &str) -> bool {
    any_part(text, |part| {
        TESTS.contains(&part)
            || part.starts_with("test")
            || part.ends_with("tests")
            || (part.ends_with("test") && part != "latest")
            || is_in(HINTS, part)
    })
}

/// Whether a project's script or task named so runs tests, by the project's own words.
fn names_tests(name: &str) -> bool {
    !name.contains('$') && any_part(name, |part| TESTS.contains(&part)) && !any_part(name, |part| is_in(NO_RUN, part))
}

/// `words` without the assignments before the command.
pub fn after_assignments(words: &[String]) -> &[String] {
    let is_assignment = |word: &String| {
        word.split_once('=').is_some_and(|(name, _)| {
            name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };

    &words[words
        .iter()
        .position(|word| !is_assignment(word))
        .unwrap_or(words.len())..]
}

/// `words` after the options before them: `valued` ones take the next word, `bare` ones none.
/// `None` when there is another, which may change what the command does.
fn after_options<'a>(words: &'a [String], valued: &[&str], bare: &[&str]) -> Option<&'a [String]> {
    let mut at = 0;
    while let Some(word) = words.get(at).filter(|word| word.starts_with('-')) {
        if word == "--" {
            return Some(&words[at + 1..]);
        }
        let joined = |option: &&str| {
            word.strip_prefix(*option)
                .is_some_and(|value| value.starts_with('=') || !option.starts_with("--"))
        };
        at += if valued.contains(&word.as_str()) {
            2
        } else if bare.contains(&word.as_str()) || valued.iter().any(joined) {
            1
        } else {
            return None;
        };
    }

    words.get(at..)
}

/// The command that a transparent wrapper runs: its exit code and output are the wrapper's.
pub struct Unwrapped<'a> {
    pub words: &'a [String],
    /// `timeout` may have ended it.
    pub timed: bool,
}

/// Takes the listed wrappers off a command. `None` when one has an option the list does not know.
pub fn unwrapped(words: &[String]) -> Option<Unwrapped<'_>> {
    // Options in the environment can make a runner do anything.
    let steers = |word: &String| {
        word.split_once('=')
            .is_some_and(|(name, value)| value.starts_with('-') && !name.starts_with("RUST") && name != "NODE_OPTIONS")
            || word.starts_with("MAKEFLAGS=")
    };
    let mut words = words;
    let mut timed = false;
    loop {
        let command = after_assignments(words);
        if words[..words.len() - command.len()].iter().any(steers) {
            return None;
        }
        words = command;
        let Some((first, rest)) = words.split_first() else {
            return Some(Unwrapped { words, timed });
        };
        let after = |subs: &[&str]| rest.split_first().filter(|(sub, _)| subs.contains(&sub.as_str()));
        words = match (first.as_str(), after(&["run", "exec", "x", "compose"])) {
            ("env", _) => after_options(rest, &["-u"], &[])?,
            ("time" | "nohup", _) => after_options(rest, &[], &["-p"])?,
            ("command", _) => after_options(rest, &[], &[])?,
            ("nice", _) => after_options(rest, &["-n"], &[])?,
            ("stdbuf", _) => after_options(rest, &["-i", "-o", "-e"], &[])?,
            ("sudo", _) => after_options(rest, &["-u"], &["-E", "-H", "-n"])?,
            ("timeout", _) => {
                timed = true;
                after_options(rest, &["-k", "-s"], &["--foreground"])?.get(1..)?
            }
            ("npx" | "bunx", _) => after_options(rest, &[], &["-y", "--yes", "--no-install"])?,
            ("npm" | "pnpm" | "yarn", Some((sub, rest))) if sub == "exec" => after_options(rest, &[], &[])?,
            ("uv" | "poetry" | "pipenv" | "pdm", Some((sub, rest))) if sub == "run" => after_options(
                rest,
                &[
                    "--with",
                    "--extra",
                    "--group",
                    "--python",
                    "--directory",
                    "--project",
                    "--package",
                ],
                &["--frozen", "--locked", "--no-sync", "--all-extras", "-q", "--quiet"],
            )?,
            ("bundle", Some((sub, rest))) if sub == "exec" => rest,
            ("mise", Some((sub, rest))) if sub == "exec" || sub == "x" => {
                let at = rest.iter().position(|word| word.starts_with('-'))?;
                rest[at..].strip_prefix(&["--".to_owned()])?
            }
            ("docker" | "podman" | "docker-compose", Some((sub, rest))) => {
                let rest = if sub == "compose" {
                    let rest = after_options(rest, &["-f", "-p", "--profile", "--env-file"], &[])?;
                    rest.split_first().filter(|(sub, _)| *sub == "exec" || *sub == "run")?.1
                } else {
                    rest
                };
                after_options(
                    rest,
                    &["-u", "--user", "-e", "--env", "-w", "--workdir", "-v", "--name"],
                    &["-i", "-t", "-it", "-T", "--rm"],
                )?
                .get(1..)?
            }
            _ => return Some(Unwrapped { words, timed }),
        };
    }
}

/// The runner a command starts, and whether its options leave no doubt that it runs tests.
pub fn runner(words: &[String]) -> Option<(Runner, bool)> {
    let (first, rest) = words.split_first()?;
    let name = first.rsplit('/').next().unwrap_or(first);
    let toolchain = usize::from(name == "cargo" && rest.first().is_some_and(|word| word.starts_with('+')));
    let rest = &rest[toolchain..];
    let global = || {
        after_options(
            rest,
            &["-C", "--manifest-path", "--config", "--color"],
            &["--locked", "--offline", "--frozen", "-q", "-B"],
        )
    };
    for rest in [Some(rest), global()].into_iter().flatten() {
        for (program, start, runner) in RUNNERS {
            if program == name
                && rest.len() >= start.len()
                && rest.iter().zip(start).all(|(word, expected)| word == expected)
            {
                return Some((Runner::of(runner), is_plain(&rest[start.len()..])));
            }
        }
    }

    project_task(first, name, rest).map(|rest| (Runner::PROJECT, is_plain(rest)))
}

fn is_plain(words: &[String]) -> bool {
    words.iter().all(|word| {
        let name = word.split('=').next().unwrap_or(word);
        !word.contains('$') && (!word.starts_with('-') || word == "--" || is_in(PLAIN, name))
    })
}

/// The arguments of a project's own script or task, when it is named as one that runs tests.
fn project_task<'a>(first: &str, name: &str, rest: &'a [String]) -> Option<&'a [String]> {
    const MANAGER: [&str; 10] = [
        "--prefix",
        "-C",
        "--dir",
        "--cwd",
        "--filter",
        "-F",
        "-w",
        "--workspace",
        "-j",
        "--jobs",
    ];
    let task = |rest: &'a [String]| {
        let (task, rest) = after_options(rest, &MANAGER, &["-s", "--silent"])?.split_first()?;
        names_tests(task).then_some(rest)
    };
    match name {
        "make" | "gmake" => {
            let targets = after_options(rest, &["-C", "-f", "-j"], &["-s", "--silent", "-B"])?;
            let all_plain = targets.iter().all(|word| !word.starts_with('-') && !word.contains('='));
            (all_plain && targets.iter().any(|target| names_tests(target))).then_some(&[])
        }
        "just" => task(rest),
        "npm" | "pnpm" | "yarn" | "bun" | "mise" | "composer" | "deno" => {
            let rest = after_options(rest, &MANAGER, &["-s", "--silent"])?;
            let (sub, after) = rest.split_first()?;
            match sub.as_str() {
                "run" | "run-script" | "r" | "task" => task(after),
                "test" | "t" if name != "mise" && name != "deno" => Some(after),
                sub if matches!(name, "yarn" | "pnpm" | "composer") && names_tests(sub) => Some(after),
                _ => None,
            }
        }
        "bash" | "sh" => {
            let (file, rest) = rest.split_first()?;
            is_test_script(file).then_some(rest)
        }
        _ => (first.contains('/') && is_test_script(first)).then_some(rest),
    }
}

/// Whether a file is a shell script of the project's that runs tests: one elsewhere is not, whatever
/// its name, and a file of another language may only hold them.
fn is_test_script(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);

    !file.starts_with(['-', '/', '$', '~']) && names_tests(name) && (!name.contains('.') || name.ends_with(".sh"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_runner_has_its_own_summary() {
        assert_eq!(READ.len(), SUMMARIES.len());
        for (program, _, runner) in RUNNERS {
            assert_eq!(Runner::of(runner).is_project(), runner == "project", "{program}");
        }
    }

    #[test]
    fn a_name_is_a_test_by_its_words() {
        for name in ["test", "kitchen:test", "types:check", "run-tests", "checkAll"] {
            assert!(names_tests(name), "{name}");
        }
        for name in [
            "checkout",
            "latest",
            "deploy:check",
            "test:watch",
            "build-tests",
            "$X:test",
            "e2e",
        ] {
            assert!(!names_tests(name), "{name}");
        }
    }
}
