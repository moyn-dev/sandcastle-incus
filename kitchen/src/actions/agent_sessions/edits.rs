//! Which files a call changed, and whether a test could cover them. A session that wrote notes or
//! a scratch file has nothing to test.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Edited {
    /// Prose, or a scratch file: no test covers it.
    NoCode,
    /// Code outside the session's working directory, such as another checkout: not this session's
    /// to test, and a run of its tests may or may not cover it.
    Elsewhere,
    Code,
}

const PROSE: [&str; 9] = [
    "md", "mdx", "markdown", "txt", "rst", "adoc", "asciidoc", "textile", "org",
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
