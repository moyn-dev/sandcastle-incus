//! Which files a call changed, and whether a test could cover them. A session that wrote notes or
//! a scratch file has nothing to test.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::runners::after_assignments;
use super::shell::{Command, Line};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Edited {
    /// Prose, or a scratch file: no test covers it.
    NoCode,
    /// Code outside the session's working directory, such as another checkout: not this session's
    /// to test, and a run of its tests may or may not cover it.
    Elsewhere,
    Code,
}

const PROSE: [&str; 10] = [
    "log", "md", "mdx", "markdown", "txt", "rst", "adoc", "asciidoc", "textile", "org",
];
/// Files that are prose by their name, without an extension or with one of [`PROSE`].
const PROSE_NAMES: [&str; 16] = [
    "authors",
    "changelog",
    "changes",
    "code_of_conduct",
    "codeowners",
    "contributing",
    "contributors",
    "copying",
    "history",
    "licence",
    "license",
    "maintainers",
    "notice",
    "patents",
    "readme",
    "todo",
];
/// Files with an extension of [`PROSE`] that a build or a test reads.
const READ_BY_TOOLS: [&str; 4] = ["cmakelists.txt", "constraints.txt", "requirements.txt", "robots.txt"];
const READ_BY_TESTS: [&str; 5] = ["fixtures", "snapshots", "__snapshots__", "testdata", "golden"];
const SCRATCH: [&str; 3] = ["/tmp/", "/var/tmp/", "/private/tmp/"];
/// Where agents keep their own notes, plans and settings.
const AGENTS: [&str; 3] = [".claude", ".codex", ".gemini"];

/// What the edit of `files` is, of a session that works in `directory`. An edit that names no file
/// counts as code, and so does one of several files with code among them.
pub fn edited(files: &[String], directory: Option<&str>) -> Edited {
    files
        .iter()
        .map(|file| one(file, directory))
        .max()
        .unwrap_or(Edited::Code)
}

fn one(file: &str, directory: Option<&str>) -> Edited {
    let file = &from_home(file, directory);
    let lower = file.to_lowercase();
    let mut folders: Vec<&str> = lower.split('/').collect();
    let name = folders.pop().unwrap_or_default();
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension)),
        _ => (name, None),
    };
    let prose = extension.is_some_and(|extension| PROSE.contains(&extension))
        || (extension.is_none() && PROSE_NAMES.contains(&stem));
    let read = READ_BY_TOOLS.contains(&name)
        || (name.starts_with("requirements") && name.ends_with(".txt"))
        || folders.iter().any(|folder| READ_BY_TESTS.contains(folder));
    if prose && !read {
        return Edited::NoCode;
    }

    let outside = file.starts_with('/')
        && !directory.is_some_and(|directory| {
            file.strip_prefix(directory.trim_end_matches('/'))
                .is_some_and(|rest| rest.starts_with('/'))
        });
    if outside && (SCRATCH.iter().any(|scratch| lower.starts_with(scratch)) || is_an_agents(&folders)) {
        return Edited::NoCode;
    }
    if outside && directory.is_some() {
        return Edited::Elsewhere;
    }

    Edited::Code
}

/// `/home/lena/.claude/..`: a home directory's own, not a project's.
fn is_an_agents(folders: &[&str]) -> bool {
    folders.iter().take(4).any(|folder| AGENTS.contains(folder))
}

static PATCHED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\*\*\* (?:(?:Add|Update|Delete) File|Move to): (.+?)\s*$").unwrap());

/// The files an edit names: in a field of its input, or in a patch of Codex's.
pub fn files(input: &Value) -> Vec<String> {
    const FIELDS: [&str; 8] = [
        "file_path",
        "notebook_path",
        "fileName",
        "path",
        "AbsolutePath",
        "TargetFile",
        "Path",
        "filename",
    ];
    if let Some(patch) = input.as_str() {
        return PATCHED.captures_iter(patch).map(|found| found[1].to_owned()).collect();
    }
    let mut files: Vec<String> = FIELDS
        .iter()
        .filter_map(|name| input.get(*name)?.as_str())
        .chain(
            input
                .get("changes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|change| change.get("path")?.as_str()),
        )
        .filter(|file| !file.trim().is_empty())
        .map(str::to_owned)
        .collect();
    for name in ["input", "patch", "command", "cmd"] {
        if let Some(patch) = input.get(name).filter(|patch| patch.is_string()) {
            files.append(&mut self::files(patch));
        }
    }

    files
}

/// `~/a` as a whole path. `directory` may say where the home is; else it is somewhere outside.
fn from_home(file: &str, directory: Option<&str>) -> String {
    let home = || {
        let mut parts = directory?.split('/').skip(1);
        let (root, name) = (parts.next()?, parts.next()?);
        matches!(root, "home" | "Users").then(|| format!("/{root}/{name}"))
    };
    match file
        .strip_prefix('~')
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
    {
        Some(rest) => home().unwrap_or_else(|| "/home/~".to_owned()) + rest,
        None => file.to_owned(),
    }
}

/// `file` as a whole path, when it is one of a call made in `from`.
pub fn resolved(file: &str, from: Option<&str>) -> String {
    let whole = from_home(file, from);
    let whole = match from {
        Some(from) if !whole.is_empty() && !whole.starts_with(['/', '$']) => format!("{from}/{whole}"),
        _ => whole,
    };
    if !whole.starts_with('/') || !whole.contains("/.") {
        return whole;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in whole.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }

    format!("/{}", parts.join("/"))
}

/// Whether `place`, a resolved path, is certainly in `directory`.
pub fn is_inside(place: &str, directory: Option<&str>) -> bool {
    let Some(directory) = directory else { return true };

    place
        .strip_prefix(directory.trim_end_matches('/'))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Where the commands of a line run, as far as its own `cd`s say. `None` is where it started.
#[derive(Default)]
pub struct Place(pub Option<String>);

impl Place {
    pub fn follow(&mut self, command: &Command) {
        let words = after_assignments(&command.words);
        match words.first().map(String::as_str) {
            Some("cd" | "pushd") => {
                let to = words[1..].iter().find(|word| !word.starts_with('-') || *word == "-");
                self.0 = match to.map(String::as_str) {
                    None => Some("~".to_owned()),
                    Some("-") => Some("$OLDPWD".to_owned()),
                    Some(to) => Some(self.of(to)),
                };
            }
            Some("popd") => self.0 = Some("$OLDPWD".to_owned()),
            _ => {}
        }
    }

    fn of(&self, file: &str) -> String {
        match &self.0 {
            // A name can be as long as the line, and so can what the `cd`s before it add up to.
            Some(place) if place.len() < 4096 && !file.is_empty() && !file.starts_with(['/', '~', '$']) => {
                format!("{}/{file}", place.trim_end_matches('/'))
            }
            _ => file.to_owned(),
        }
    }
}

/// The file a redirection writes, and whether it only adds to it.
pub fn written_by(redirect: &str) -> Option<(&str, bool)> {
    let redirect = redirect.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&');
    let file = redirect.strip_prefix('>')?;
    let (file, adds) = match file.strip_prefix('>') {
        Some(file) => (file, true),
        None => (file.trim_start_matches('|'), false),
    };
    let copies = |file: &str| file == "-" || file.chars().all(|c| c.is_ascii_digit());
    let file = match file.strip_prefix('&') {
        Some(file) if copies(file) => return None,
        Some(file) => file,
        None => file,
    };

    (!file.starts_with("/dev/")).then_some((file, adds))
}

/// What the commands of a line likely write. A file whose name is not known is `""`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Writes {
    pub files: Vec<String>,
    /// It may have changed anything: a script elsewhere, or a line that cannot be read.
    pub anything: bool,
}

const INTERPRETERS: &str = " bash sh zsh node ruby perl php python python3 ";

static WRITTEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)
        \bopen\(\s*(?:[frbu]*["']([^"'\n]+)["']|[^,"'\n]*)\s*,\s*(?:mode\s*=\s*)?["'][rbt]*[wax+]
        |(?:\bPath\(\s*[frbu]*["']([^"'\n]+)["']\s*\)\s*)?\.write_(?:text|bytes)\(
        |\b(?:writeFile|appendFile)(?:Sync)?\(\s*(?:["'`]([^"'`\n]+)["'`])?
        |\b(?:File\.write|file_put_contents)\(\s*(?:["']([^"'\n]+)["'])?"#,
    )
    .unwrap()
});
static WRITE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\bstd(?:out|err)\.)?\bwrite\(").unwrap());
/// A script that runs commands, which may write.
static RUNS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bsubprocess\b|\bos\.system\b|\bexec(?:File)?Sync\b|child_process|\bspawnSync\b").unwrap()
});

/// The files a script writes, by the calls in its text.
fn written_in(script: &str) -> Vec<String> {
    let mut files: Vec<String> = WRITTEN
        .captures_iter(script)
        .map(|found| {
            let name = found.iter().skip(1).flatten().next();
            name.map_or_else(String::new, |name| name.as_str().to_owned())
        })
        .collect();
    if files.is_empty() && WRITE.captures_iter(script).any(|found| found.get(1).is_none()) {
        files.push(String::new());
    }

    files
}

/// What `commands`, which are some of `line`'s, write. `place` is where the first one runs. A script
/// is read only when `searched`.
pub fn writes(line: &Line, commands: &[Command], place: &mut Place, searched: bool) -> Writes {
    let mut writes = Writes::default();
    for command in commands {
        let mut add = |file: &str| writes.files.push(place.of(file));
        command
            .redirects
            .iter()
            .filter_map(|redirect| written_by(redirect))
            .for_each(|(file, _)| add(file));
        let mut words = after_assignments(&command.words);
        if words
            .first()
            .is_some_and(|word| matches!(word.as_str(), "sudo" | "xargs" | "find" | "env" | "time" | "command"))
        {
            let inner = words
                .iter()
                .position(|word| matches!(word.as_str(), "sed" | "perl" | "patch" | "tee" | "cp" | "mv"));
            words = inner.map_or(&[], |at| &words[at..]);
        }
        let Some((first, rest)) = words.split_first() else {
            continue;
        };
        let name = first.rsplit('/').next().unwrap_or(first);
        let has = |flags: &[&str]| rest.iter().any(|word| flags.contains(&word.as_str()));
        let short = |letter: char| {
            rest.iter().any(|word| {
                word.starts_with('-') && !word.starts_with("--") && word.len() < 12 && word.contains(letter)
            })
        };
        let operands: Vec<&String> = rest.iter().filter(|word| !word.starts_with('-')).collect();
        match name {
            "sed" | "perl" if short('i') || rest.iter().any(|word| word.starts_with("--in-place")) => {
                // The first operand is the program, also after `-e`.
                match operands.get(1..).filter(|files| !files.is_empty()) {
                    Some(files) => files.iter().for_each(|file| add(file)),
                    None => add(""),
                }
            }
            "tee" => operands.iter().for_each(|file| add(file)),
            "cp" => add(operands.last().map_or("", |file| file.as_str())),
            "mv" => operands.iter().for_each(|file| add(file)),
            "patch" if !has(&["--dry-run"]) => add(""),
            "git" if has(&["apply"]) && !has(&["--check", "--stat", "--numstat", "--summary"]) => add(""),
            _ if name.len() < 24
                && INTERPRETERS.contains(&format!(
                    " {} ",
                    name.trim_end_matches(|c: char| c == '.' || c.is_ascii_digit())
                )) =>
            {
                let is_shell = matches!(name, "bash" | "sh" | "zsh");
                let inline = short('c') || short('e');
                let scripts = command
                    .texts
                    .iter()
                    .filter_map(|text| line.texts.get(*text))
                    .chain(rest.iter().filter(|_| inline));
                for script in scripts {
                    if !searched {
                        writes.anything = true;
                        break;
                    }
                    written_in(script).iter().for_each(|file| add(file));
                    writes.anything |= is_shell || RUNS.is_match(script);
                }
                let elsewhere = operands.first().is_some_and(|file| file.starts_with(['/', '~', '$']));
                writes.anything |= elsewhere && !inline && command.texts.is_empty();
            }
            _ => {}
        }
        place.follow(command);
    }

    writes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_code_by_its_name_and_its_place() {
        for (file, expected) in [
            ("/w/README.md", Edited::NoCode),
            ("docs/a.MDX", Edited::NoCode),
            ("LICENSE", Edited::NoCode),
            ("LICENSE.txt", Edited::NoCode),
            ("/w/notes.rst", Edited::NoCode),
            ("/tmp/a.py", Edited::NoCode),
            ("/home/lena/.claude/settings.json", Edited::NoCode),
            ("/other/a.rs", Edited::Elsewhere),
            ("/work/a.rs", Edited::Elsewhere),
            ("/other/README.md", Edited::NoCode),
            ("/w/a.rs", Edited::Code),
            ("a.rs", Edited::Code),
            ("/w/.claude/hooks/a.sh", Edited::Code),
            ("/w/Dockerfile", Edited::Code),
            ("/w/.env", Edited::Code),
            ("license.go", Edited::Code),
            ("requirements-dev.txt", Edited::Code),
            ("tests/fixtures/a.md", Edited::Code),
        ] {
            assert_eq!(one(file, Some("/w")), expected, "{file}");
        }
        assert_eq!(one("/tmp/w/a.rs", Some("/tmp/w")), Edited::Code, "it works there");
        assert_eq!(one("/any/a.rs", None), Edited::Code, "nothing says where it works");
        assert_eq!(edited(&[], Some("/w")), Edited::Code);
    }
}
