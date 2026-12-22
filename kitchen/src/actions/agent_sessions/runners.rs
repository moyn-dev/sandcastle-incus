//! Which commands run tests, from a table of known runners, and what each runner prints when it is
//! done. A command that may run tests and is not known to is [`Class::Maybe`]: saying nothing of
//! it is better than saying something wrong.

use std::sync::LazyLock;

use regex::Regex;

use super::shell::Simple;

/// A test runner, by the summaries it can end with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Runner(u32);

/// What a command is, once what stands around it (`env`, `timeout 60`, `npx`) is taken off.
#[derive(Debug, PartialEq, Eq)]
pub enum Class {
    Tests(Runner),
    Maybe,
    /// Another shell runs this line.
    Script(String),
    Other,
}

/// How each runner says that tests failed, and that they passed. A runner whose passing line can
/// stand while an earlier part failed has no passing line here.
const SUMMARIES: [(&str, &str, Option<&str>); 20] = [
    (
        "cargo",
        r"^test result: FAILED|^error: (?:test|doctest) failed|^error: \d+ targets? failed|^error: could not compile|^\s*Summary \[.*\b[1-9]\d* (?:failed|timed out)",
        Some(r"^test result: ok\.|^\s*Summary \[.*\b\d+ passed"),
    ),
    ("go", r"^\s*--- FAIL|^FAIL\b", Some(r"^ok\s+\S+\s|^PASS$")),
    (
        "vitest",
        r"^\s*(?:Test Files|Tests)\s+[1-9]\d* failed|^\s*Errors\s+[1-9]\d* error",
        Some(r"^\s*Test Files\s+\d+ passed"),
    ),
    (
        "jest",
        r"^\s*(?:Test Suites|Tests):\s+[1-9]\d* failed",
        Some(r"^Test Suites:\s+(?:\d+ skipped, )?\d+ passed"),
    ),
    ("mocha", r"^\s*[1-9]\d* failing\b", Some(r"^\s*\d+ passing\b")),
    (
        "node",
        r"^\s*(?:#|ℹ) (?:fail|cancelled) [1-9]",
        Some(r"^\s*(?:#|ℹ) fail 0$"),
    ),
    ("bun", r"^\s*[1-9]\d* fail$", Some(r"^\s*0 fail$")),
    ("playwright", r"^\s*[1-9]\d* (?:failed|interrupted)$", None),
    ("cypress", r"\b[1-9]\d* of \d+ failed\b", Some(r"All specs passed!")),
    (
        "tsc",
        r"\berror TS\d+:|\bFound [1-9]\d* errors?\b",
        Some(r"\bFound 0 errors\b"),
    ),
    (
        "pytest",
        r"^=*\s*(?:\d+ [a-z]+, )*[1-9]\d* (?:failed|errors?)\b.* in \d",
        Some(r"^=*\s*(?:\d+ [a-z]+, )*\d+ passed\b.* in \d"),
    ),
    ("unittest", r"^FAILED \(", Some(r"^OK(?: \(.*\))?$")),
    (
        "phpunit",
        r"^(?:FAILURES|ERRORS)!|^(?:Tests: \d+, .*)?\b(?:Failures|Errors): [1-9]",
        Some(r"^OK \(\d+ tests?, \d+ assertions?\)"),
    ),
    (
        "pest",
        r"^\s*Tests:\s+[1-9]\d* failed",
        Some(r"^\s*Tests:\s+(?:\d+ [a-z]+, )*\d+ passed \(\d+ assertions?\)"),
    ),
    (
        "rspec",
        r"^\d+ examples?, (?:[1-9]\d* failures?|.*\b[1-9]\d* errors? occurred)",
        Some(r"^\d+ examples?, 0 failures(?:, \d+ pending)?$"),
    ),
    (
        "minitest",
        r"^\d+ (?:runs|tests), \d+ assertions, (?:[1-9]\d* failures|\d+ failures, [1-9]\d* errors)",
        Some(r"^\d+ (?:runs|tests), \d+ assertions, 0 failures, 0 errors"),
    ),
    (
        "counts",
        r"^(?:\d+ doctests?, )?\d+ tests?, [1-9]\d* failures?\b|^not ok \d|^\d+% tests passed, [1-9]\d* tests? failed|^FAILED \| \d+ passed",
        Some(r"^(?:\d+ doctests?, )?\d+ tests?, 0 failures\b|^100% tests passed|^ok \| \d+ passed"),
    ),
    ("dotnet", r"^\s*Failed!\s+- Failed:|^Test Run Failed", None),
    (
        "java",
        r"BUILD FAIL(?:URE|ED)\b|^\[ERROR\].*There are test failures",
        Some(r"BUILD SUCCESS(?:FUL)?\b"),
    ),
    ("swift", r"\bExecuted \d+ tests?, with [1-9]\d* failures?", None),
];

static READ: LazyLock<Vec<(Regex, Option<Regex>)>> = LazyLock::new(|| {
    let line = |pattern: &str| Regex::new(&format!("(?m){pattern}")).expect("a summary's pattern compiles");
    SUMMARIES
        .iter()
        .map(|(_, failed, passed)| (line(failed), passed.map(line)))
        .collect()
});

static NOISE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]|\r|(?m)^ *\d+(?:\t|→)").unwrap());

/// The runner did not start, whatever the exit code says.
static NEVER_RAN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)\bcommand not found\b|^(?:\S*sh: |\S+: line \d+: ).*(?:not found|No such file or directory|Permission denied)|(?i)missing script|No rule to make target|no such command|no tasks? .*found",
    )
    .unwrap()
});

impl Runner {
    /// Runs what the project says, so any runner's summary may be in its output.
    pub const PROJECT: Self = Self(u32::MAX);

    /// The runner of one or more of [`SUMMARIES`].
    fn of(names: &[&str]) -> Self {
        Self(
            SUMMARIES
                .iter()
                .enumerate()
                .filter(|(_, (name, ..))| names.contains(name))
                .map(|(index, _)| 1 << index)
                .sum(),
        )
    }

    pub fn shares(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub fn is_project(self) -> bool {
        self == Self::PROJECT
    }
}

/// Which runners' summaries stand in a text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    failed: u32,
    passed: u32,
    pub never_ran: bool,
}

impl Report {
    pub fn of(text: &str) -> Self {
        let text = NOISE.replace_all(text, "");
        let mut report = Self {
            never_ran: NEVER_RAN.is_match(&text),
            ..Self::default()
        };
        for (index, (failed, passed)) in READ.iter().enumerate() {
            report.failed |= u32::from(failed.is_match(&text)) << index;
            report.passed |= u32::from(passed.as_ref().is_some_and(|passed| passed.is_match(&text))) << index;
        }

        report
    }

    /// Whether the tests of `runner` passed, as its own summary says.
    pub fn says(&self, runner: Runner) -> Option<bool> {
        if self.failed & runner.0 != 0 {
            return Some(false);
        }

        (self.passed & runner.0 != 0).then_some(true)
    }
}

/// The words of a name: `kitchen:test`, `run-tests.sh`, `checkAll`.
fn parts(name: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() || (c.is_ascii_uppercase() && lower) {
            parts.push(String::new());
        }
        lower = c.is_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            parts.last_mut().expect("one part").push(c.to_ascii_lowercase());
        }
    }

    parts
}

const TESTS: [&str; 10] = [
    "test",
    "tests",
    "check",
    "checks",
    "verify",
    "typecheck",
    "unittest",
    "unittests",
    "doctest",
    "selftest",
];
const LIKE_TESTS: [&str; 9] = [
    "e2e",
    "smoke",
    "ci",
    "validate",
    "spec",
    "specs",
    "integration",
    "qa",
    "testing",
];

/// Whether a script or task named so runs tests, by the project's own words.
fn names_tests(name: &str) -> bool {
    parts(name).iter().any(|part| TESTS.contains(&part.as_str()))
}

fn hints_tests(name: &str) -> bool {
    parts(name)
        .iter()
        .any(|part| TESTS.contains(&part.as_str()) || LIKE_TESTS.contains(&part.as_str()))
}

/// Whether an argument names tests: an option or a text with blanks in it does not.
fn argues_tests(word: &str) -> bool {
    !is_flag(word) && !word.contains(char::is_whitespace) && !word.contains("://") && hints_tests(word)
}

/// Whether a line that could not be read mentions a test at all.
pub fn mentions_tests(line: &str) -> bool {
    hints_tests(line)
}

/// A name's own class: a project's task, one that only sounds like tests, or neither.
fn task(name: &str) -> Class {
    // `deploy:check` looks at a deployment.
    let checks_another = parts(name)
        .iter()
        .any(|part| ["deploy", "release", "update", "updates", "version", "health", "status"].contains(&part.as_str()));
    if names_tests(name) && !checks_another {
        Class::Tests(Runner::PROJECT)
    } else if hints_tests(name) {
        Class::Maybe
    } else {
        Class::Other
    }
}

/// Options with which a runner runs nothing.
const RUNS_NOTHING: [&str; 13] = [
    "--no-run",
    "--list",
    "--list-tests",
    "--listTests",
    "--help",
    "--version",
    "--dry-run",
    "--just-print",
    "--collect-only",
    "--co",
    "--showConfig",
    "--init",
    "-h",
];

/// Programs that read, move or print things, or that check style and types without being a test by
/// this Kitchen's definition. What their arguments mention is no test run.
const NO_TESTS: &str = " grep rg egrep fgrep ag cat bat ls ll tree echo printf git gh glab sed awk gawk perl head tail find fd cp mv rm mkdir rmdir touch chmod chown ln wc sort uniq cut tr diff cmp comm cd pushd popd pwd export unset set shopt alias source . true false : test [ [[ (( read sleep date which type hash curl wget jq yq tee less more stat file du df ps kill pkill pgrep killall tar zip unzip gzip gunzip zstd openssl sqlite3 psql mysql redis-cli systemctl journalctl apt apt-get dpkg brew pip pip3 pipx dig host nslookup ping ss netstat lsof strings od xxd base64 md5sum sha256sum readlink realpath basename dirname id whoami uname hostname wait jobs exit return break continue local declare readonly trap shift umask ulimit code vim vi nano open xdg-open codex claude agy rustc rustfmt gofmt prettier eslint stylelint biome oxlint ruff black isort flake8 mypy pyright shellcheck shfmt actionlint hadolint getent free seq column fold nl paste split join mktemp rsync scp patch apply_patch goreleaser op sc-port ";

fn is_flag(word: &str) -> bool {
    word.starts_with('-') && word.len() > 1
}

/// `words` after its leading options, of which those in `valued` take the next word.
fn after_flags<'a>(mut words: &'a [String], valued: &[&str]) -> &'a [String] {
    while let Some(word) = words.first().filter(|word| is_flag(word)) {
        let skip = if word == "--" {
            return &words[1..];
        } else if valued.contains(&word.as_str()) {
            2
        } else {
            1
        };
        words = words.get(skip..).unwrap_or_default();
    }

    words
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let name = name.trim_end_matches('+');
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn program(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// The command another program runs, as far as it is one: `timeout 60 npx --yes vitest run` is
/// `vitest run`.
pub fn unwrapped(words: &[String]) -> &[String] {
    let mut words = words;
    for _ in 0..12 {
        let Some(at) = words.iter().position(|word| !is_assignment(word)) else {
            return &[];
        };
        words = &words[at..];
        let rest = &words[1..];
        let sub = rest.first().map(String::as_str).unwrap_or_default();
        let inner = match program(&words[0]) {
            "env" => after_flags(rest, &["-u", "--unset", "-C", "--chdir"]),
            "sudo" | "doas" => after_flags(rest, &["-u", "-g", "-h", "-p", "-C", "-D", "--user", "--group"]),
            "time" | "nohup" | "exec" | "builtin" | "setsid" | "chronic" | "unbuffer" => after_flags(rest, &["-a"]),
            "command" if !matches!(sub, "-v" | "-V") => after_flags(rest, &[]),
            "nice" => after_flags(rest, &["-n", "--adjustment"]),
            "ionice" => after_flags(rest, &["-c", "-n"]),
            "stdbuf" => after_flags(rest, &["-i", "-o", "-e"]),
            "xvfb-run" => after_flags(rest, &["-n", "-s", "--server-args"]),
            "timeout" | "gtimeout" => after_flags(rest, &["-s", "-k", "--signal", "--kill-after"])
                .get(1..)
                .unwrap_or_default(),
            "mise" | "rtx" if matches!(sub, "exec" | "x") => match rest.iter().position(|word| word == "--") {
                Some(at) => &rest[at + 1..],
                None => return words,
            },
            "npx" | "bunx" | "pnpx" => after_flags(rest, &["-p", "--package"]),
            "npm" | "pnpm" | "yarn" | "bun" => {
                let rest = after_flags(rest, PACKAGE_FLAGS);
                match rest.first().map(String::as_str) {
                    Some("exec" | "x" | "dlx") => after_flags(&rest[1..], &["-p", "--package"]),
                    Some("workspace") if program(&words[0]) == "yarn" => return words,
                    _ => return words,
                }
            }
            "uv" | "poetry" | "pipenv" | "pdm" | "rye" | "hatch" if sub == "run" => after_flags(
                &rest[1..],
                &[
                    "--with",
                    "--with-editable",
                    "--with-requirements",
                    "--extra",
                    "--group",
                    "--only-group",
                    "--no-group",
                    "--python",
                    "-p",
                    "--directory",
                    "--project",
                    "--package",
                    "--env-file",
                    "--index",
                    "--index-url",
                    "-P",
                ],
            ),
            "uvx" => after_flags(rest, &["--with", "--from", "--python", "-p"]),
            "bundle" if sub == "exec" => after_flags(&rest[1..], &[]),
            "docker" | "podman" | "nerdctl" | "docker-compose" => match in_container(&words[0], rest) {
                Some(inner) => inner,
                None => return words,
            },
            _ => return words,
        };
        words = inner;
    }

    words
}

const PACKAGE_FLAGS: &[&str] = &["--prefix", "-C", "--dir", "--cwd", "--filter", "-F", "--workspace"];

/// The command `docker exec` or `docker compose run` runs in a container.
fn in_container<'a>(name: &str, rest: &'a [String]) -> Option<&'a [String]> {
    const GLOBAL: [&str; 10] = [
        "-f",
        "--file",
        "-p",
        "--project-name",
        "--profile",
        "--env-file",
        "--project-directory",
        "-H",
        "--context",
        "--ansi",
    ];
    const RUN: [&str; 28] = [
        "-u",
        "--user",
        "-e",
        "--env",
        "--env-file",
        "-w",
        "--workdir",
        "-v",
        "--volume",
        "--name",
        "--network",
        "--entrypoint",
        "-p",
        "--publish",
        "--mount",
        "--platform",
        "-m",
        "--memory",
        "--cpus",
        "--index",
        "-l",
        "--label",
        "--add-host",
        "--tmpfs",
        "--pull",
        "--gpus",
        "--shm-size",
        "-h",
    ];
    let mut rest = after_flags(rest, &GLOBAL);
    if name != "docker-compose" && rest.first().is_some_and(|word| word == "compose") {
        rest = after_flags(&rest[1..], &GLOBAL);
    }
    if !matches!(rest.first()?.as_str(), "exec" | "run") {
        return None;
    }

    after_flags(&rest[1..], &RUN).get(1..).filter(|inner| !inner.is_empty())
}

/// What one simple command is.
pub fn class(simple: &Simple) -> Class {
    let words = unwrapped(&simple.words);
    let Some(first) = words.first() else {
        return Class::Other;
    };
    let text = simple.redirects.text.as_deref();
    let rest = &words[1..];
    let name = program(first);
    let runs_nothing = rest
        .iter()
        .any(|word| RUNS_NOTHING.contains(&word.split('=').next().unwrap_or(word)));
    let found = match name {
        "bash" | "sh" | "zsh" | "dash" => shell(rest, text),
        "eval" => return Class::Script(rest.join(" ")),
        "mise" | "rtx" if rest.first().is_some_and(|word| word == "exec" || word == "x") => {
            match rest.iter().position(|word| word == "-c" || word == "--command") {
                Some(at) => Class::Script(rest.get(at + 1).cloned().unwrap_or_default()),
                None => Class::Other,
            }
        }
        _ => known(first, name, rest, text),
    };

    match found {
        Class::Tests(_) | Class::Maybe if runs_nothing => Class::Other,
        found => found,
    }
}

/// `bash -lc "line"`, `bash script.sh`, or `bash` with its line in a heredoc.
fn shell(rest: &[String], text: Option<&str>) -> Class {
    let mut words = rest;
    while let Some(word) = words.first().filter(|word| is_flag(word) || word.starts_with('+')) {
        let line = !word.starts_with("--") && word.contains('c');
        words = &words[1..];
        if line {
            let script = after_flags(words, &["-o"]);
            return Class::Script(script.first().cloned().unwrap_or_default());
        }
        if word == "-o" {
            words = words.get(1..).unwrap_or_default();
        }
    }
    match (words.first(), text) {
        (Some(file), _) => script(file, &words[1..]),
        (None, Some(text)) => Class::Script(text.to_owned()),
        (None, None) => Class::Other,
    }
}

/// A script by its path. One outside the project is not the project's own, whatever its name.
fn script(file: &str, rest: &[String]) -> Class {
    if file.contains("/target/") && file.contains("/deps/") || file.starts_with("target/") && file.contains("/deps/") {
        return Class::Tests(Runner::of(&["cargo"]));
    }
    let own = !file.starts_with("/tmp/") && !file.starts_with("/var/") && !file.starts_with('$');
    if own && names_tests(program(file)) {
        return Class::Tests(Runner::PROJECT);
    }
    let said = rest.iter().take_while(|word| *word != "--").take(4);
    // A directory such as `boxtest/`.
    let in_tests = parts(file).iter().any(|part| {
        (part.ends_with("test") || part.ends_with("tests")) && !["latest", "contest", "attest"].contains(&part.as_str())
    });
    if in_tests || hints_tests(file) || said.into_iter().any(|word| argues_tests(word)) {
        return Class::Maybe;
    }

    Class::Other
}

/// The class of a program by the table.
fn known(path: &str, name: &str, rest: &[String], text: Option<&str>) -> Class {
    let tests = |names: &[&str]| Class::Tests(Runner::of(names));
    let when = |condition: bool, class: Class| if condition { class } else { Class::Other };
    let has = |word: &str| rest.iter().any(|other| other == word);
    let bare = after_flags(rest, &[]);
    let sub = bare.first().map(String::as_str).unwrap_or_default();
    // `vitest@latest`, as `npx` takes it.
    let name = name
        .split_once('@')
        .map_or(name, |(name, _)| if name.is_empty() { path } else { name });

    match name {
        "cargo" => {
            let rest = after_flags(rest, &["--manifest-path", "-C", "--config", "--color", "-Z"]);
            let rest = match rest.first() {
                Some(word) if word.starts_with('+') => after_flags(&rest[1..], &["--manifest-path", "-C", "--config"]),
                _ => rest,
            };
            match rest.first().map(String::as_str) {
                Some("test" | "t" | "llvm-cov" | "tarpaulin" | "miri") => tests(&["cargo"]),
                Some("nextest") => {
                    let sub = after_flags(&rest[1..], &["--config-file", "--manifest-path"]).first();
                    when(sub.is_some_and(|sub| sub == "run" || sub == "r"), tests(&["cargo"]))
                }
                Some("run" | "r" | "watch" | "xtask" | "make" | "hack") => {
                    when(rest[1..].iter().any(|word| argues_tests(word)), Class::Maybe)
                }
                _ => Class::Other,
            }
        }
        "go" => {
            let rest = after_flags(rest, &["-C"]);
            match rest.first().map(String::as_str) {
                Some("test") => when(
                    !rest
                        .iter()
                        .any(|word| word == "-c" || word == "-n" || word.starts_with("-list")),
                    tests(&["go"]),
                ),
                Some("run") => when(rest[1..].iter().any(|word| argues_tests(word)), Class::Maybe),
                _ => Class::Other,
            }
        }
        "gotestsum" => tests(&["go"]),
        "npm" | "pnpm" | "yarn" | "bun" => package(name, after_flags(rest, PACKAGE_FLAGS)),
        "deno" => match sub {
            "test" => tests(&["counts"]),
            "task" => bare.get(1).map_or(Class::Other, |name| task(name)),
            _ => Class::Other,
        },
        "node" | "tsx" | "ts-node" => match rest.iter().find(|word| !is_flag(word)) {
            _ if has("--test") => tests(&["node"]),
            _ if has("-e") || has("-p") || has("--eval") || text.is_some() => embedded(rest, text),
            Some(file) => script(file, &[]),
            None => Class::Other,
        },
        "tsc" | "vue-tsc" => when(!has("--watch") && !has("-w") && !has("-v"), tests(&["tsc"])),
        "svelte-check" => Class::Tests(Runner::PROJECT),
        "vitest" => when(!matches!(sub, "list" | "bench" | "init"), tests(&["vitest"])),
        "jest" => tests(&["jest"]),
        "mocha" => tests(&["mocha"]),
        "ava" | "tap" | "jasmine" | "tox" | "nox" | "cucumber-js" => Class::Tests(Runner::PROJECT),
        "playwright" => when(sub == "test", tests(&["playwright"])),
        "cypress" => when(sub == "run", tests(&["cypress"])),
        "pytest" | "py.test" => tests(&["pytest"]),
        "coverage" => when(sub == "run", python(&bare[1.min(bare.len())..], text)),
        "python" | "python2" | "python3" => python(rest, text),
        "ruby" => match rest.iter().find(|word| !is_flag(word)) {
            Some(file) if !has("-e") => script(file, &[]),
            _ => embedded(rest, text),
        },
        "phpunit" | "paratest" => tests(&["phpunit"]),
        "pest" => tests(&["pest", "phpunit"]),
        "php" => match bare.first() {
            Some(file) if program(file) == "artisan" => when(
                bare.get(1).is_some_and(|word| word == "test"),
                tests(&["pest", "phpunit"]),
            ),
            Some(file) if matches!(program(file), "phpunit" | "pest" | "paratest") => tests(&["pest", "phpunit"]),
            Some(file) => script(file, &[]),
            None => Class::Other,
        },
        "artisan" | "sail" => when(
            has("test") || has("phpunit") || has("pest"),
            tests(&["pest", "phpunit"]),
        ),
        "composer" => match sub {
            "run" | "run-script" => after_flags(&bare[1..], &[])
                .first()
                .map_or(Class::Other, |name| task(name)),
            "exec" => when(rest.iter().any(|word| argues_tests(word)), Class::Maybe),
            "validate" | "check-platform-reqs" => Class::Other,
            name => task(name),
        },
        "rspec" => tests(&["rspec"]),
        "rails" | "rake" => {
            if sub == "test" || sub.starts_with("test:") {
                tests(&["minitest"])
            } else {
                when(hints_tests(sub), Class::Maybe)
            }
        }
        // `exec` and `run` are taken off before this, unless they could not be read.
        "docker" | "podman" | "nerdctl" | "docker-compose" => when(
            (has("exec") || has("run")) && rest.iter().any(|word| argues_tests(word)),
            Class::Maybe,
        ),
        "ctest" => when(!has("-N"), tests(&["counts"])),
        "bats" => tests(&["counts"]),
        "mix" => when(sub == "test", tests(&["counts"])),
        "dotnet" => when(sub == "test", tests(&["dotnet"])),
        "swift" => when(sub == "test", tests(&["swift"])),
        "zig" => when(
            sub == "test" || (sub == "build" && has("test")),
            Class::Tests(Runner::PROJECT),
        ),
        "flutter" | "dart" | "bazel" | "turbo" | "nx" | "moon" | "laravel" | "vp" | "sbt" | "lein" | "gleam"
        | "stack" | "cabal" | "crystal" => match sub {
            "test" | "check" => Class::Tests(Runner::PROJECT),
            "run" => bare.get(1).map_or(Class::Other, |name| task(name)),
            _ => when(rest.iter().any(|word| argues_tests(word)), Class::Maybe),
        },
        "mvn" | "mvnw" => {
            if rest
                .iter()
                .any(|word| word.starts_with("-DskipTests") || word == "-Dmaven.test.skip=true")
            {
                Class::Other
            } else if ["test", "verify", "integration-test"].iter().any(|goal| has(goal)) {
                tests(&["java"])
            } else {
                when(has("install") || has("package") || has("deploy"), Class::Maybe)
            }
        }
        "gradle" | "gradlew" => {
            let mut goals = rest
                .iter()
                .enumerate()
                .filter(|(at, word)| {
                    !is_flag(word) && !matches!(rest.get(at.wrapping_sub(1)).map(String::as_str), Some("-x" | "-p"))
                })
                .map(|(_, word)| word.rsplit(':').next().unwrap_or(word));
            if goals.clone().any(names_tests) {
                tests(&["java"])
            } else {
                when(goals.any(|goal| goal == "build"), Class::Maybe)
            }
        }
        "make" | "gmake" | "just" | "task" | "ninja" => {
            let mut words = rest;
            let mut found = Class::Other;
            if has("-n") || has("-q") {
                return found;
            }
            while !words.is_empty() {
                words = after_flags(
                    words,
                    &[
                        "-C",
                        "-f",
                        "-d",
                        "-o",
                        "-W",
                        "--directory",
                        "--file",
                        "--makefile",
                        "--justfile",
                        "--working-directory",
                        "-t",
                    ],
                );
                let Some(target) = words.first() else { break };
                match task(target) {
                    Class::Tests(runner) => return Class::Tests(runner),
                    Class::Maybe => found = Class::Maybe,
                    _ => {}
                }
                // What follows a recipe of `just` is its arguments.
                words = if name == "just" { &[] } else { &words[1..] };
            }
            found
        }
        "mise" | "rtx" => {
            let bare = after_flags(rest, &["-C", "--cd", "-E", "--env"]);
            let bare = match bare.first().map(String::as_str) {
                Some("tasks") => &bare[1..],
                _ => bare,
            };
            match bare.first().map(String::as_str) {
                Some("run" | "r") => after_flags(&bare[1..], &["-C", "--cd", "-j", "--jobs", "-E"])
                    .first()
                    .map_or(Class::Other, |name| task(name)),
                Some(name) => when(names_tests(name) && name != "test-tool", Class::Maybe),
                None => Class::Other,
            }
        }
        _ if NO_TESTS.contains(&format!(" {name} ")) && !(name == "test" && path.contains('/')) => Class::Other,
        _ if path.contains('/') || name.contains('.') => script(path, rest),
        // Anything else, such as `ssh host cargo test`.
        _ => when(rest.iter().any(|word| argues_tests(word)), Class::Maybe),
    }
}

fn package(manager: &str, rest: &[String]) -> Class {
    let Some(sub) = rest.first() else {
        return Class::Other;
    };
    match sub.as_str() {
        "test" | "t" | "tst" if manager == "bun" => Class::Tests(Runner::of(&["bun"])),
        "test" | "t" | "tst" => Class::Tests(Runner::PROJECT),
        "run" | "run-script" => after_flags(&rest[1..], PACKAGE_FLAGS)
            .first()
            .map_or(Class::Other, |name| task(name)),
        "workspace" | "workspaces" | "recursive" | "-r" => {
            if rest.iter().any(|word| argues_tests(word)) {
                Class::Maybe
            } else {
                Class::Other
            }
        }
        "ci" | "install" | "i" | "add" | "remove" | "list" | "ls" | "why" | "audit" | "view" | "info" | "outdated"
        | "publish" | "pack" | "init" | "link" | "config" | "cache" | "update" | "upgrade" | "create" | "version"
        | "check" => Class::Other,
        _ if manager == "npm" => Class::Other,
        // `yarn lint` runs a script, `yarn jest` a program.
        name => match known(name, program(name), &rest[1..], None) {
            Class::Other => task(name),
            found => found,
        },
    }
}

fn python(rest: &[String], text: Option<&str>) -> Class {
    let words = after_flags_until_module(rest);
    match words.first().map(String::as_str) {
        Some("-m") => match words.get(1).map(String::as_str) {
            Some("pytest") => Class::Tests(Runner::of(&["pytest"])),
            Some("unittest") => Class::Tests(Runner::of(&["unittest"])),
            Some("tox" | "nox") => Class::Tests(Runner::PROJECT),
            Some("coverage") => python(words.get(3..).unwrap_or_default(), None),
            Some(_) | None => Class::Other,
        },
        Some("-c") => embedded(words, text),
        Some("-") | None => embedded(&[], text),
        Some(file) if program(file) == "manage.py" => match words.get(1).map(String::as_str) {
            Some("test") => Class::Tests(Runner::of(&["unittest", "pytest"])),
            _ => Class::Other,
        },
        Some(file) => script(file, &words[1..]),
    }
}

/// Python's own options before `-m`, `-c` or the file.
fn after_flags_until_module(mut words: &[String]) -> &[String] {
    while let Some(word) = words.first() {
        if !is_flag(word) || matches!(word.as_str(), "-m" | "-c") {
            break;
        }
        words = words
            .get(if word == "-X" || word == "-W" { 2 } else { 1 }..)
            .unwrap_or_default();
    }

    words
}

/// A program given on the command line may run commands of its own.
fn embedded(words: &[String], text: Option<&str>) -> Class {
    let runs_commands = |code: &str| {
        [
            "subprocess",
            "os.system",
            "execSync",
            "spawnSync",
            "child_process",
            "system(",
        ]
        .iter()
        .any(|call| code.contains(call))
            && hints_tests(code)
    };
    if words.iter().map(String::as_str).chain(text).any(runs_commands) {
        Class::Maybe
    } else {
        Class::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class_of(line: &str) -> Class {
        class(&Simple {
            words: line.split_whitespace().map(str::to_owned).collect(),
            ..Simple::default()
        })
    }

    #[test]
    fn a_text_or_an_option_that_mentions_a_test_makes_nothing_a_test_run() {
        for words in [
            ["note", "ran the tests again"],
            ["tool", "--skip-repo-check"],
            ["tool", "latest"],
        ] {
            let simple = Simple {
                words: words.map(str::to_owned).to_vec(),
                ..Simple::default()
            };
            assert_eq!(class(&simple), Class::Other, "{words:?}");
        }
        assert_eq!(class_of("bash /opt/latest/run.sh"), Class::Other);
    }

    #[test]
    fn every_summary_pattern_compiles_and_has_its_own_bit() {
        assert_eq!(READ.len(), SUMMARIES.len());
        assert_eq!(Runner::of(&["cargo", "go"]).0, 0b11);
    }

    #[test]
    fn a_command_is_known_by_its_runner() {
        for line in [
            "cargo +nightly test -p a",
            "cargo --locked nextest run",
            "npm --prefix kitchen test",
            "pnpm --filter a run check",
            "yarn jest",
            "yarn test:unit",
            "npx vitest@latest",
            "npm exec -- jest",
            "go -C x test ./...",
            "php vendor/bin/phpunit",
            "vendor/bin/pest",
            "bin/rails test",
            "./gradlew :app:test -x lint",
            "mvn -q verify",
            "make -j 4 build test",
            "just check",
            "mise run -j 4 kitchen:check",
            "docker compose -f a.yml run --rm -e A=b app npm test",
            "docker exec -it web pytest",
            "bash scripts/run-tests.sh",
            "node scripts/checkLinks.js",
            "python3 manage.py test",
            "coverage run -m pytest",
            "target/debug/deps/app-1f test_a",
            "vp check",
            "command cargo test",
        ] {
            assert!(
                matches!(class_of(line), Class::Tests(_)),
                "{line}: {:?}",
                class_of(line)
            );
        }
        for line in [
            "bash scripts/e2e.sh",
            "make e2e-safe",
            "mvn install",
            "./gradlew build",
            "/tmp/check.sh",
            "xargs cargo test",
            "sc exec box cargo test",
            "cargo run -- test",
            "make smoke",
            "bash images/boxtest/tools.sh",
            "mise run deploy:check",
            "make smoke",
        ] {
            assert_eq!(class_of(line), Class::Maybe, "{line}");
        }
        for line in [
            "cargo build",
            "cargo check",
            "cargo clippy",
            "npm ci",
            "npm run build",
            "npm run checkout:build",
            "make",
            "make -n test",
            "make checkout",
            "git checkout test",
            "test -f tests",
            "rm -rf tests",
            "mise ls",
            "mise exec -- cargo build",
            "gh pr checks",
            "command -v pytest",
            "docker compose up test",
            "curl https://x/test",
            "playwright install",
            "go build ./test",
            "tsc --version",
            "python3 -m json.tool test.json",
            "A=test",
        ] {
            assert_eq!(class_of(line), Class::Other, "{line}");
        }
    }
}
