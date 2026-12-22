//! What one command line does, for an insight: which of its commands run tests and what the line's
//! exit code and output can say of them, what it commits, pushes and opens, and which files it
//! shows. An exit code is a test's own only when no other command could have set it.

use super::runners::{Class, Runner, class, mentions_tests, unwrapped};
use super::shell::{self, Node, Redirects, Simple};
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
    pub tests: Vec<Tests>,
    /// A command may have run tests, and nothing says whether it did.
    pub maybe: bool,
    /// It applies a patch of Codex's to files.
    pub patches: bool,
    pub outcomes: Vec<Outcome>,
    shows: Vec<Shown>,
}

/// One command of a line that runs tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tests {
    pub runner: Runner,
    /// The line ends well only if this did.
    ok_is_its_own: bool,
    /// The line fails only if this did.
    failure_is_its_own: bool,
    view: View,
    /// It may have run more than once: a failure need not be its last.
    repeats: bool,
    /// Where its output is written.
    files: Vec<String>,
}

/// How much of a command's output a reader sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum View {
    Nothing,
    /// Some of it: a failure in it is one, and one may be hidden.
    Part,
    /// Enough that a failure would show.
    Whole,
}

/// A file a line shows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    file: String,
    view: View,
}

impl Line {
    pub fn of(text: &str) -> Self {
        let mut line = Self::default();
        let mut reader = Reader {
            line: &mut line,
            pipefail: false,
            depth: 0,
        };
        reader.read(unquoted_script(text), &Around::default());
        // One runner's summaries of two runs are not told apart.
        for at in 0..line.tests.len() {
            let runner = line.tests[at].runner;
            line.tests[at].repeats |=
                (0..line.tests.len()).any(|other| other != at && line.tests[other].runner.shares(runner));
        }
        // What it wrote to a file and then showed.
        for test in &mut line.tests {
            if test.view == View::Nothing {
                let shown = line
                    .shows
                    .iter()
                    .filter(|shown| test.files.iter().any(|file| same_file(file, &shown.file)));
                test.view = shown.map(|shown| shown.view).max().unwrap_or(View::Nothing);
            }
        }

        line
    }

    /// How much it shows of `file`.
    pub fn view_of(&self, file: &str) -> View {
        self.shows
            .iter()
            .filter(|shown| same_file(file, &shown.file))
            .map(|shown| shown.view)
            .max()
            .unwrap_or(View::Nothing)
    }
}

/// Whether two paths name one file, of which one may be relative.
pub fn same_file(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_start_matches("./"), b.trim_start_matches("./"));
    let ends =
        |long: &str, short: &str| !short.is_empty() && !short.starts_with('/') && long.ends_with(&format!("/{short}"));

    !a.is_empty() && (a == b || ends(a, b) || ends(b, a))
}

/// Codex's `["bash", "-lc", "line"]` as one line has lost the quotes around its last word.
pub(super) fn unquoted_script(text: &str) -> &str {
    let Some((shell, rest)) = text.split_once(' ') else {
        return text;
    };
    if !matches!(shell.rsplit('/').next(), Some("bash" | "sh" | "zsh")) {
        return text;
    }
    match rest.strip_prefix("-lc ").or_else(|| rest.strip_prefix("-c ")) {
        Some(script) if !script.trim_start().starts_with(['\'', '"', '$']) => script,
        _ => text,
    }
}

impl Tests {
    /// Whether the tests passed, as far as the end of their line says: its exit code when that is
    /// the tests' own, else the runner's summary. `None` when neither settles it.
    pub fn passed(&self, output: &Output) -> Option<bool> {
        let Output { exit, report, .. } = *output;
        let said = report.says(self.runner);
        match exit {
            // A project's script can end well after a failure it does not pass on.
            Some(0) if self.ok_is_its_own => {
                let doubted = self.runner.is_project() && self.view > View::Nothing && said == Some(false);
                return (!doubted).then_some(true);
            }
            // From 124 on, a code says that something stopped the command, or that it never started.
            Some(1..=123) if self.failure_is_its_own && !report.never_ran => return Some(false),
            _ => {}
        }

        self.said(output, self.view)
    }

    /// Whether the tests passed, as a reader of their output through `view` can tell.
    pub fn said(&self, output: &Output, view: View) -> Option<bool> {
        let view = if output.cut { view.min(View::Part) } else { view };
        match (output.report.says(self.runner), view) {
            (Some(false), View::Part | View::Whole) => (!self.repeats).then_some(false),
            (Some(true), View::Whole) => Some(true),
            _ => None,
        }
    }

    /// How much a reader of `file` sees of its output through `view`, when the output of its whole
    /// line is in `printed`.
    pub fn view_through(&self, shows: impl Fn(&str) -> View, printed: Option<&str>) -> View {
        let written = self.files.iter().map(|file| shows(file)).max().unwrap_or(View::Nothing);

        written.max(printed.map_or(View::Nothing, |file| shows(file).min(self.view)))
    }
}

/// What stands around a command, as far as it decides what is known of it.
#[derive(Debug, Clone)]
struct Around {
    ok: bool,
    failure: bool,
    view: View,
    repeats: bool,
    /// A filter took some of the output away.
    filtered: bool,
    files: Vec<String>,
}

impl Default for Around {
    fn default() -> Self {
        Self {
            ok: true,
            failure: true,
            view: View::Whole,
            repeats: false,
            filtered: false,
            files: Vec::new(),
        }
    }
}

impl Around {
    fn proving(&self, ok: bool, failure: bool) -> Self {
        Self {
            ok: self.ok && ok,
            failure: self.failure && failure,
            ..self.clone()
        }
    }

    fn redirected(&self, redirects: &Redirects) -> Self {
        let mut around = self.clone();
        if let Some(file) = &redirects.output {
            around.view = View::Nothing;
            if file != "/dev/null" && !self.filtered {
                around.files.push(file.clone());
            }
        }

        around
    }
}

struct Reader<'a> {
    line: &'a mut Line,
    pipefail: bool,
    /// Lines inside lines: `bash -c "bash -c .."`.
    depth: usize,
}

impl Reader<'_> {
    fn read(&mut self, text: &str, around: &Around) {
        if self.depth > 8 {
            self.line.maybe = true;
            return;
        }
        let tree = shell::parse(text);
        // What was read before the line broke is not sure to be what the shell ran.
        if tree.broken && mentions_tests(text) {
            self.line.maybe = true;
        }
        let around = around.proving(!tree.broken, !tree.broken);
        self.sequence(&tree.root, &around);
    }

    fn sequence(&mut self, nodes: &[Node], around: &Around) {
        let stops_at = nodes.iter().position(stops_at_a_failure);
        let harmless: Vec<bool> = nodes.iter().map(is_harmless).collect();
        let last = nodes.len().saturating_sub(1);
        for (at, node) in nodes.iter().enumerate() {
            let (ok, failure) = match stops_at {
                Some(from) if at > from => {
                    let others = harmless.iter().enumerate().skip(from);
                    (
                        true,
                        others.into_iter().all(|(other, harmless)| other == at || *harmless),
                    )
                }
                _ => (at == last, at == last),
            };
            // Under `set -e` a failure in `a && b` ends nothing.
            let ends = at == last || !matches!(node, Node::And(_));
            self.node(node, &around.proving(ok && ends, failure && ends));
        }
    }

    fn all(&mut self, nodes: &[Node], around: &Around) {
        let harmless: Vec<bool> = nodes.iter().map(is_harmless).collect();
        for (at, node) in nodes.iter().enumerate() {
            let alone = harmless
                .iter()
                .enumerate()
                .all(|(other, harmless)| other == at || *harmless);
            self.node(node, &around.proving(true, alone));
        }
    }

    fn node(&mut self, node: &Node, around: &Around) {
        match node {
            Node::Simple(simple) => self.simple(simple, around),
            Node::And(nodes) => self.all(nodes, around),
            Node::Or(nodes) => {
                let gives_up = nodes.last().is_some_and(|node| {
                    matches!(node, Node::Simple(simple) if simple.words.first().is_some_and(|word| word == "exit" || word == "return")
                        && simple.words.get(1).is_none_or(|code| code != "0"))
                });
                let repeats = nodes.iter().filter(|node| has_tests(node)).count() > 1;
                for (at, node) in nodes.iter().enumerate() {
                    let mut around = around.proving(at == 0 && gives_up && nodes.len() == 2, true);
                    around.repeats |= repeats;
                    self.node(node, &around);
                }
            }
            Node::Pipe(nodes) => self.pipe(nodes, around),
            Node::Group(body, redirects) => self.sequence(body, &around.redirected(redirects)),
            Node::Not(node) | Node::Background(node) => self.node(node, &around.proving(false, false)),
            Node::Block {
                body,
                repeats,
                redirects,
            } => {
                let mut around = around.redirected(redirects).proving(false, false);
                around.repeats |= repeats;
                body.iter().for_each(|node| self.node(node, &around));
            }
        }
    }

    fn pipe(&mut self, nodes: &[Node], around: &Around) {
        let last = nodes.len() - 1;
        for (at, node) in nodes.iter().enumerate() {
            let mut inside = if at == last {
                around.proving(true, !self.pipefail || nodes[..at].iter().all(is_harmless))
            } else {
                let alone = nodes
                    .iter()
                    .enumerate()
                    .all(|(other, node)| other == at || is_harmless(node));
                around.proving(self.pipefail, self.pipefail && alone)
            };
            for filter in &nodes[at + 1..] {
                match filter {
                    Node::Simple(filter) => {
                        let words = unwrapped(&filter.words);
                        if words.first().is_some_and(|word| word == "tee") {
                            let files = words[1..]
                                .iter()
                                .filter(|word| !word.starts_with('-') && !inside.filtered);
                            inside.files.extend(files.cloned());
                        } else if !shows_failures(words) {
                            inside.view = inside.view.min(View::Part);
                            inside.filtered = true;
                        }
                        inside = inside.redirected(&filter.redirects);
                    }
                    _ => {
                        inside.view = inside.view.min(View::Part);
                        inside.filtered = true;
                    }
                }
            }
            self.node(node, &inside);
        }
    }

    fn simple(&mut self, simple: &Simple, around: &Around) {
        let unseen = Around {
            ok: false,
            failure: false,
            view: View::Nothing,
            repeats: around.repeats,
            filtered: true,
            files: Vec::new(),
        };
        simple.inner.iter().for_each(|node| self.node(node, &unseen));

        let around = around.redirected(&simple.redirects);
        let words = unwrapped(&simple.words);
        if words.first().is_some_and(|word| word == "set") {
            self.pipefail |= words.iter().any(|word| word == "pipefail");
        }
        match class(simple) {
            Class::Tests(runner) => {
                let mut view = around.view;
                // Cargo goes on after a failure and says so at its end, on its errors.
                if simple.redirects.errors_apart && words.iter().any(|word| word == "--no-fail-fast") {
                    view = view.min(View::Part);
                }
                self.line.tests.push(Tests {
                    runner,
                    ok_is_its_own: around.ok,
                    failure_is_its_own: around.failure,
                    view,
                    repeats: around.repeats,
                    files: around.files,
                });
            }
            Class::Maybe => self.line.maybe = true,
            Class::Script(text) => {
                self.depth += 1;
                let pipefail = std::mem::take(&mut self.pipefail);
                self.read(&text, &around);
                self.pipefail = pipefail;
                self.depth -= 1;
            }
            Class::Other => {
                self.line.patches |= words.first().is_some_and(|word| word == "apply_patch");
                self.line.outcomes.extend(outcome(words));
                self.shows(words, simple.redirects.input.as_deref(), around.view);
            }
        }
    }

    fn shows(&mut self, words: &[String], input: Option<&str>, view: View) {
        let Some(name) = words.first() else { return };
        if !matches!(
            name.as_str(),
            "tail" | "cat" | "bat" | "head" | "grep" | "rg" | "egrep" | "sed" | "awk" | "less" | "more"
        ) {
            return;
        }
        let view = if shows_failures(words) {
            view
        } else {
            view.min(View::Part)
        };
        let files = words[1..]
            .iter()
            .map(String::as_str)
            .filter(|word| !word.starts_with('-'));
        self.line.shows.extend(files.chain(input).map(|file| Shown {
            file: file.to_owned(),
            view,
        }));
    }
}

/// `set -e`, after which a sequence ends at the first command that fails.
fn stops_at_a_failure(node: &Node) -> bool {
    let Node::Simple(simple) = node else { return false };
    simple.words.first().is_some_and(|word| word == "set")
        && simple.words[1..]
            .iter()
            .any(|word| word == "errexit" || (word.starts_with('-') && !word.starts_with("--") && word.contains('e')))
}

/// Whether a command that is no test does not fail, so a failure beside it is another's.
fn is_harmless(node: &Node) -> bool {
    match node {
        Node::Simple(simple) => match unwrapped(&simple.words).first() {
            None => true,
            Some(word) => {
                matches!(
                    word.as_str(),
                    "cd" | "pushd"
                        | "popd"
                        | "echo"
                        | "printf"
                        | "export"
                        | "set"
                        | "unset"
                        | "true"
                        | ":"
                        | "date"
                        | "sleep"
                        | "pwd"
                        | "tail"
                        | "tee"
                        | "cat"
                ) || matches!(class(simple), Class::Tests(_))
            }
        },
        Node::And(nodes) | Node::Pipe(nodes) | Node::Group(nodes, _) => nodes.iter().all(is_harmless),
        Node::Or(nodes) => nodes.iter().any(is_harmless),
        Node::Background(_) => true,
        Node::Not(_) | Node::Block { .. } => false,
    }
}

fn has_tests(node: &Node) -> bool {
    match node {
        Node::Simple(simple) => matches!(class(simple), Class::Tests(_)),
        Node::And(nodes) | Node::Or(nodes) | Node::Pipe(nodes) | Node::Group(nodes, _) => nodes.iter().any(has_tests),
        Node::Block { body, .. } => body.iter().any(has_tests),
        Node::Not(node) | Node::Background(node) => has_tests(node),
    }
}

/// Whether a filter lets the line through that says a test failed.
fn shows_failures(words: &[String]) -> bool {
    let Some((name, rest)) = words.split_first() else {
        return false;
    };
    let flag = |letter: char| {
        rest.iter()
            .any(|word| word.starts_with('-') && !word.starts_with("--") && word.contains(letter))
    };
    match name.as_str() {
        "tail" => !rest.iter().any(|word| word.starts_with('+')),
        "cat" | "bat" | "tee" | "sort" | "uniq" | "less" | "more" => true,
        "grep" | "egrep" | "rg" => {
            let Some(pattern) = rest
                .iter()
                .find(|word| !word.starts_with('-') && word.parse::<u32>().is_err())
            else {
                return false;
            };
            let lower = pattern.to_lowercase();
            if flag('q') || flag('c') || flag('l') || flag('L') || flag('m') || flag('o') {
                return false;
            }
            if flag('v') {
                return !["fail", "error", "result"].iter().any(|word| lower.contains(word));
            }
            pattern.contains("FAIL")
                || (flag('i') && lower.contains("fail"))
                || (lower.contains("test result") && !lower.contains("ok"))
        }
        _ => false,
    }
}

/// What a command does to the outcome: `git commit`, `git push`, `gh pr create`, `gh pr merge`.
/// `--auto` only arms a merge.
fn outcome(words: &[String]) -> Option<Outcome> {
    let (name, rest) = words.split_first()?;
    let has = |flags: &[&str]| rest.iter().any(|word| flags.contains(&word.as_str()));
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
